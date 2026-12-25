//! 🏦 CODEF 은행 잔액 자동 조회 (services/banks.py 와 같은 일 · 같은 저장 모양)
//!   키 · 연결 아이디 · 생년월일은 settings.json "banks" 에 암호화(Fernet)로 · 조회 결과는 data/banks_state.json
//!   하루 100회 제한 - 1시간마다 (새로고침은 10분 지나야) · 모든 은행이 계속 실패하면 데모 종료로 보고 직접 입력으로 옮김
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

const REFRESH_SEC: f64 = 3600.0;
const MIN_GAP_SEC: f64 = 600.0;
const ENDED_AUTH_N: i64 = 3;
const ENDED_ANY_N: i64 = 24;
const AUTH_WORDS: [&str; 11] = ["토큰", "인증", "권한", "만료", "계약", "서비스", "token", "auth", "401", "403", "expire"];

pub const BANKS_ID: [(&str, &str); 11] = [("0004", "국민"), ("0088", "신한"), ("0081", "하나"), ("0011", "농협"), ("0003", "기업"), ("0023", "SC제일"),
    ("0031", "iM뱅크(대구)"), ("0037", "전북"), ("0039", "경남"), ("0045", "새마을금고"), ("0071", "우체국")];
pub const BANKS_EXTRA: [(&str, &str); 6] = [("0034", "광주"), ("0032", "부산"), ("0035", "제주"), ("0002", "산업"), ("0007", "수협"), ("0048", "신협")];

static TOKEN: Mutex<Option<(String, f64)>> = Mutex::new(None);

fn oauth() -> String {
    std::env::var("TRADEROS_CODEF_OAUTH").unwrap_or_else(|_| "https://oauth.codef.io/oauth/token".into())
}

fn api() -> String {
    std::env::var("TRADEROS_CODEF_API").unwrap_or_else(|_| "https://development.codef.io".into())
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn bank_name(o: &str) -> String {
    BANKS_ID.iter().chain(BANKS_EXTRA.iter()).find(|x| x.0 == o).map(|x| x.1.to_string()).unwrap_or_else(|| o.to_string())
}

fn cert_ok(o: &str) -> bool {
    BANKS_ID.iter().chain(BANKS_EXTRA.iter()).any(|x| x.0 == o)
}

fn id_ok(o: &str) -> bool {
    BANKS_ID.iter().any(|x| x.0 == o)
}

/// settings.json "banks" (없으면 빈 것) - None = 모양이 이상함
pub fn raw(data: &Path) -> Option<Map<String, Value>> {
    let st = crate::settings::get(data).ok()?;
    match st.get("banks") { None | Some(Value::Null) => Some(Map::new()), Some(Value::Object(m)) => Some(m.clone()), Some(v) if !crate::pyfmt::truthy(Some(v)) => Some(Map::new()), _ => None }
}

fn put(data: &Path, cur: &Map<String, Value>) -> Option<()> {
    crate::settings::update(data, &json!({"banks": cur}), false, None).ok().map(|_| ())
}

/// _dec - 풀지 못하면 None
pub fn dec(data: &Path, m: &Map<String, Value>, k: &str) -> Option<Value> {
    let t = m.get(k)?.as_str().filter(|s| !s.is_empty())?;
    serde_json::from_str(&crate::wallets::fernet_decrypt(data, t)?).ok()
}

/// _enc - json.dumps 모양 그대로 암호화
fn enc(data: &Path, v: &Value) -> Option<String> {
    crate::wallets::fernet_encrypt(data, &py_dumps(v))
}

fn py_dumps(v: &Value) -> String {
    match v {
        Value::Array(a) => format!("[{}]", a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("{}: {}", ascii_str(k), py_dumps(x))).collect::<Vec<_>>().join(", ")),
        Value::String(s) => ascii_str(s),
        o => o.to_string(),
    }
}

/// json.dumps 기본 (ensure_ascii=True)
fn ascii_str(s: &str) -> String {
    let mut o = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{08}' => o.push_str("\\b"),
            '\u{0c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    o.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// str(x) - None 은 "None"
fn s_none(v: Option<&Value>) -> String {
    match v { None | Some(Value::Null) => "None".into(), o => s_of(o) }
}

fn s_of(v: Option<&Value>) -> String {
    match v { Some(Value::String(s)) => s.clone(), Some(Value::Null) | None => String::new(), Some(o) => crate::settings::py_str(o) }
}

// ── 상태 파일 ──
fn state_path(data: &Path) -> std::path::PathBuf {
    data.join("banks_state.json")
}

pub fn load_state(data: &Path) -> Map<String, Value> {
    match std::fs::read(state_path(data)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn save_state(data: &Path, st: &Map<String, Value>) {
    let tmp = data.join("banks_state.json.tmp");
    if std::fs::write(&tmp, crate::py_dumps(&Value::Object(st.clone()))).is_ok() {
        let _ = std::fs::rename(&tmp, state_path(data));
    }
}

fn resume(data: &Path) {
    let mut st = load_state(data);
    if crate::pyfmt::truthy(st.get("ended")) || crate::pyfmt::truthy(st.get("fail")) {
        st.remove("ended");
        st.remove("fail");
        st.insert("at".into(), json!(0));
        save_state(data, &st);
    }
}

/// cfg()["manual"] 모양
fn manual_list(m: &Map<String, Value>) -> Option<Vec<Value>> {
    let mut out = vec![];
    match m.get("manual") {
        Some(Value::Array(a)) => for x in a {
            let Value::Object(x) = x else { return None };
            let amt = match x.get("amount") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::float(v)?.ok()?, _ => 0.0 };
            let at = match x.get("at") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::int(v)?.ok()?, _ => 0 };
            out.push(json!({"name": x.get("name").cloned().unwrap_or(json!("")), "amount": amt, "at": at, "via": x.get("via").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!(""))}));
        },
        Some(v) if crate::pyfmt::truthy(Some(v)) => return None,
        _ => {}
    }
    Some(out)
}

/// banks.cfg() - 화면용 (키 · 연결 아이디는 안 보냄) · hook_token 이 없으면 만들어 저장
pub fn cfg(data: &Path) -> Option<Value> {
    let mut r = raw(data)?;
    if !crate::pyfmt::truthy(r.get("hook_token")) {
        let mut b = [0u8; 24];
        getrandom::getrandom(&mut b).ok()?;
        let t = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, b);
        r.insert("hook_token".into(), json!(t));
        put(data, &r)?;
    }
    let keys = dec(data, &r, "codef_enc").unwrap_or(Value::Null);
    let cid = keys.get("client_id").map(|v| s_of(Some(v))).unwrap_or_default();
    let ol = r.get("org_login").cloned().unwrap_or(json!({}));
    let orgs: Vec<Value> = r.get("orgs").and_then(|v| v.as_array()).cloned().unwrap_or_default().iter().map(|o| {
        let os = s_of(Some(o));
        json!({"organization": o, "name": bank_name(&os), "login": if ol.get(&os).and_then(|v| v.as_str()) == Some("0") { "인증서" } else { "아이디" }})
    }).collect();
    let banks_id: Map<String, Value> = BANKS_ID.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    let mut banks_cert = banks_id.clone();
    for (k, v) in BANKS_EXTRA {
        banks_cert.insert(k.to_string(), json!(v));
    }
    let ended = load_state(data).get("ended").and_then(|e| e.get("at")).cloned().filter(|v| crate::pyfmt::truthy(Some(v))).unwrap_or(json!(0));
    Some(json!({
        "manual": manual_list(&r)?, "hook_token": r["hook_token"],
        "codef": !cid.is_empty(),
        "codef_id": if cid.is_empty() { String::new() } else { format!("{}…", cid.chars().take(6).collect::<String>()) },
        "orgs": orgs, "banks": banks_cert.clone(), "banks_id": banks_id, "banks_cert": banks_cert, "codef_ended": ended,
    }))
}

pub fn set_keys(data: &Path, client_id: &str, client_secret: &str, public_key: &str) -> Result<(), String> {
    let (a, b) = (client_id.trim_matches(crate::tgset::py_space), client_secret.trim_matches(crate::tgset::py_space));
    let c: String = public_key.split(crate::tgset::py_space).collect();
    if a.is_empty() || b.is_empty() || c.is_empty() {
        return Err("CODEF Client ID · Client Secret · 공개키(Public Key)를 모두 넣어 주세요 (codef.io 마이페이지 → 키 관리, 데모)".into());
    }
    let mut r = raw(data).ok_or("")?;
    let mut k = Map::new();
    k.insert("client_id".into(), json!(a));
    k.insert("client_secret".into(), json!(b));
    k.insert("public_key".into(), json!(c));
    r.insert("codef_enc".into(), json!(enc(data, &Value::Object(k)).ok_or("")?));
    put(data, &r).ok_or("")?;
    *TOKEN.lock().unwrap() = None;
    resume(data);
    Ok(())
}

/// clear_codef - (Python 과 같게 - 설정 합치기라 지운 칸이 남을 수 있음)
pub fn clear(data: &Path) -> Option<()> {
    let mut r = raw(data)?;
    for k in ["codef_enc", "connected_enc", "orgs", "birth_enc", "org_login"] {
        r.shift_remove(k);
    }
    put(data, &r)?;
    *TOKEN.lock().unwrap() = None;
    save_state(data, &Map::new());
    Some(())
}

// ── CODEF 부르기 ──
async fn token(data: &Path, http: &reqwest::Client) -> Result<String, String> {
    if let Some((t, exp)) = TOKEN.lock().unwrap().clone() {
        if exp > now() + 60.0 {
            return Ok(t);
        }
    }
    let r = raw(data).ok_or("설정")?;
    let keys = dec(data, &r, "codef_enc").unwrap_or(Value::Null);
    let cid = s_of(keys.get("client_id"));
    if cid.is_empty() {
        return Err("CODEF 키가 없습니다".into());
    }
    let auth = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("{cid}:{}", s_of(keys.get("client_secret"))));
    let res = http.post(oauth()).header("Authorization", format!("Basic {auth}")).form(&[("grant_type", "client_credentials"), ("scope", "read")])
        .timeout(Duration::from_secs(15)).send().await.map_err(|e| e.to_string())?;
    let code = res.status().as_u16();
    if code != 200 {
        return Err(format!("CODEF 토큰 실패 ({code}) - Client ID · Secret 을 확인하세요"));
    }
    let j: Value = res.json().await.map_err(|e| e.to_string())?;
    let t = j["access_token"].as_str().ok_or("'access_token'")?.to_string();
    let exp = match j.get("expires_in") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::int(v).and_then(|x| x.ok()).unwrap_or(600000), _ => 600000 };
    *TOKEN.lock().unwrap() = Some((t.clone(), now() + exp as f64));
    Ok(t)
}

/// unquote_plus
fn unquote_plus(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => { out.push(b' '); i += 1; }
            b'%' if i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() => {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'%'));
                i += 3;
            }
            c => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn call(data: &Path, http: &reqwest::Client, path: &str, body: &Value) -> Result<Value, String> {
    let tok = token(data, http).await?;
    let r = http.post(format!("{}{path}", api())).json(body).header("Authorization", format!("Bearer {tok}")).timeout(Duration::from_secs(60)).send().await.map_err(|e| e.to_string())?;
    let code = r.status().as_u16();
    let text = unquote_plus(&r.text().await.unwrap_or_default());
    let j: Value = serde_json::from_str(&text).map_err(|_| format!("CODEF 응답을 읽지 못함 ({code})"))?;
    let res = j.get("result").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({}));
    if res.get("code").and_then(|v| v.as_str()) != Some("CF-00000") {
        let mut extra = String::new();
        if let Some(el) = j.get("data").and_then(|d| d.get("errorList")).and_then(|v| v.as_array()) {
            for e in el {
                let m = e.get("message").filter(|v| crate::pyfmt::truthy(Some(v))).or(e.get("code"));
                extra = format!(" · {}", s_none(m));
            }
        }
        let msg = res.get("message").filter(|v| crate::pyfmt::truthy(Some(v))).or(res.get("code"));
        return Err(format!("{}{extra}", s_none(msg)));
    }
    Ok(j.get("data").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({})))
}

/// _rsa - 키가 없으면 Python 과 같은 KeyError 글 · 공개키가 이상하면 Python 에게 (오류 글이 다름)
fn rsa_enc(data: &Path, pw: &str) -> Result<String, Fail> {
    use rsa::pkcs8::DecodePublicKey;
    let r = raw(data).ok_or(Fail::Py)?;
    let keys = dec(data, &r, "codef_enc").unwrap_or(Value::Null);
    let pk = match keys.get("public_key") { None => return Err(Fail::Other("'public_key'".into())), Some(Value::String(x)) => x.clone(), _ => return Err(Fail::Py) };
    let der = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, pk).map_err(|_| Fail::Py)?;
    let pk = rsa::RsaPublicKey::from_public_key_der(&der).map_err(|_| Fail::Py)?;
    let mut rng = rsa::rand_core::OsRng;
    let ct = pk.encrypt(&mut rng, rsa::Pkcs1v15Encrypt, pw.as_bytes()).map_err(|_| Fail::Py)?;
    Ok(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, ct))
}

pub enum Fail {
    Value(String),           // ValueError → 400 그대로
    Other(String),           // 그 밖 → 400 "은행 연결 실패: …"
    Py,                      // 오류 글을 똑같이 못 만듦 (아무것도 안 바꾼 채) → Python
}

fn b64_ok(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() % 4 != 0 || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/' || c == b'=') {
        return if s.is_empty() { Some(0) } else { None };
    }
    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, s).ok().map(|v| v.len())
}

/// connect_bank - 비밀번호 · 인증서는 CODEF 로만 (저장 안 함)
pub async fn connect(data: &Path, http: &reqwest::Client, org: &str, login_id: &str, password: &str, birth: &str, cert_der: &str, cert_key: &str) -> Result<(), Fail> {
    let cert = !cert_der.is_empty() || !cert_key.is_empty();
    if !(if cert { cert_ok(org) } else { id_ok(org) }) {
        return Err(Fail::Value(format!("이 은행은 {}", if cert { "인증서로 연결할 수 없습니다" } else { "아이디로 안 됩니다 - 인증서 방식으로 연결하세요" })));
    }
    let mut acc = Map::new();
    for (k, v) in [("countryCode", "KR"), ("businessType", "BK"), ("clientType", "P"), ("organization", org)] {
        acc.insert(k.into(), json!(v));
    }
    if cert {
        let (Some(dl), Some(kl)) = (b64_ok(cert_der), b64_ok(cert_key)) else { return Err(Fail::Value("인증서 파일을 읽지 못했습니다".into())) };
        if !(100 < dl && dl < 20000 && 100 < kl && kl < 20000) {
            return Err(Fail::Value("signCert.der · signPri.key 파일이 맞는지 확인하세요".into()));
        }
        if password.is_empty() {
            return Err(Fail::Value("인증서 비밀번호를 넣어 주세요".into()));
        }
        acc.insert("loginType".into(), json!("0"));
        acc.insert("derFile".into(), json!(cert_der));
        acc.insert("keyFile".into(), json!(cert_key));
        acc.insert("password".into(), json!(rsa_enc(data, password)?));
    } else {
        if login_id.is_empty() || password.is_empty() {
            return Err(Fail::Value("인터넷뱅킹 아이디와 비밀번호를 넣어 주세요".into()));
        }
        acc.insert("loginType".into(), json!("1"));
        acc.insert("id".into(), json!(login_id));
        acc.insert("password".into(), json!(rsa_enc(data, password)?));
    }
    let birth: String = birth.chars().filter(|c| c.is_ascii_digit()).collect();
    if !birth.is_empty() {
        if birth.len() != 8 {
            return Err(Fail::Value("생년월일은 YYYYMMDD 8자리로 넣어 주세요".into()));
        }
        acc.insert("birthDate".into(), json!(birth));
    }
    let lt = acc["loginType"].clone();
    let cur = raw(data).ok_or(Fail::Other("설정".into()))?;
    let mut connected = dec(data, &cur, "connected_enc").and_then(|v| v.get("id").cloned()).filter(|v| crate::pyfmt::truthy(Some(v)));
    match &connected {
        Some(c) => { call(data, http, "/v1/account/add", &json!({"connectedId": c, "accountList": [Value::Object(acc)]})).await.map_err(Fail::Other)?; }
        None => {
            let d = call(data, http, "/v1/account/create", &json!({"accountList": [Value::Object(acc)]})).await.map_err(Fail::Other)?;
            connected = d.get("connectedId").filter(|v| crate::pyfmt::truthy(Some(v))).cloned();
            if connected.is_none() {
                return Err(Fail::Other("CODEF 가 연결 아이디를 주지 않았습니다".into()));
            }
        }
    }
    let mut cur = raw(data).ok_or(Fail::Other("설정".into()))?;
    cur.insert("connected_enc".into(), json!(enc(data, &json!({"id": connected})).ok_or(Fail::Other("암호화".into()))?));
    let mut orgs: Vec<String> = cur.get("orgs").and_then(|v| v.as_array()).cloned().unwrap_or_default().iter().map(|o| s_of(Some(o))).collect();
    orgs.push(org.to_string());
    orgs.sort();
    orgs.dedup();
    cur.insert("orgs".into(), json!(orgs));
    let mut ol = cur.get("org_login").and_then(|v| v.as_object()).cloned().unwrap_or_default();
    ol.insert(org.into(), lt);
    cur.insert("org_login".into(), Value::Object(ol));
    if !birth.is_empty() {
        let mut b = dec(data, &cur, "birth_enc").and_then(|v| v.as_object().cloned()).unwrap_or_default();
        b.insert(org.into(), json!(birth));
        cur.insert("birth_enc".into(), json!(enc(data, &Value::Object(b)).ok_or(Fail::Other("암호화".into()))?));
    }
    put(data, &cur).ok_or(Fail::Other("저장".into()))?;
    resume(data);
    let mut st = load_state(data);
    st.insert("at".into(), json!(0));
    save_state(data, &st);
    Ok(())
}

pub async fn disconnect(data: &Path, http: &reqwest::Client, org: &str) -> Option<()> {
    let cur = raw(data)?;
    if let Some(c) = dec(data, &cur, "connected_enc").and_then(|v| v.get("id").cloned()).filter(|v| crate::pyfmt::truthy(Some(v))) {
        let lt = cur.get("org_login").and_then(|o| o.get(org)).cloned().unwrap_or(json!("1"));
        let _ = call(data, http, "/v1/account/delete", &json!({"connectedId": c, "accountList": [
            {"countryCode": "KR", "businessType": "BK", "clientType": "P", "organization": org, "loginType": lt}]})).await;
    }
    let mut cur = raw(data)?;
    let orgs: Vec<Value> = cur.get("orgs").and_then(|v| v.as_array()).cloned().unwrap_or_default().into_iter().filter(|o| s_of(Some(o)) != org).collect();
    cur.insert("orgs".into(), Value::Array(orgs));
    let ol: Map<String, Value> = cur.get("org_login").and_then(|v| v.as_object()).cloned().unwrap_or_default().into_iter().filter(|(k, _)| k != org).collect();
    cur.insert("org_login".into(), Value::Object(ol));
    put(data, &cur)?;
    let mut st = load_state(data);
    let banks: Vec<Value> = st.get("banks").and_then(|v| v.as_array()).cloned().unwrap_or_default().into_iter().filter(|b| b.get("organization").map(|o| s_of(Some(o))).as_deref() != Some(org)).collect();
    st.insert("banks".into(), Value::Array(banks));
    save_state(data, &st);
    Some(())
}

/// _end - 데모 종료: 조회를 멈추고 은행마다 마지막 잔액을 직접 입력으로
fn end(data: &Path, st: Map<String, Value>, why: &str) -> Option<Map<String, Value>> {
    let r = raw(data)?;
    let mut items = manual_list(&r)?;
    let mut names: Vec<String> = items.iter().map(|m| s_of(m.get("name"))).collect();
    let mut moved = vec![];
    for b in st.get("banks").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        let name = s_of(b.get("name").filter(|v| crate::pyfmt::truthy(Some(v))).or(b.get("organization")));
        if name.is_empty() || names.contains(&name) {
            continue;
        }
        let amt = match b.get("amount") { Some(v) if crate::pyfmt::truthy(Some(v)) => v.as_f64()?, _ => 0.0 };
        items.push(json!({"name": name, "amount": amt}));
        let at = b.get("ok_at").filter(|v| crate::pyfmt::truthy(Some(v))).or(st.get("ok_at")).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
        moved.push(json!({"name": name, "amount": amt, "at": at}));
        names.push(name);
    }
    if !moved.is_empty() {
        let mut bm = Map::new();
        bm.insert("manual_banks".into(), Value::Array(items));
        crate::wallets::admin_put(data, &bm)?;
    }
    let n = now() as i64;
    let mut out = Map::new();
    out.insert("at".into(), json!(n));
    out.insert("banks".into(), json!([]));
    out.insert("reminded".into(), st.get("reminded").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({})));
    out.insert("ended".into(), json!({"at": n, "why": why.chars().take(200).collect::<String>(), "moved": moved, "notified": false}));
    save_state(data, &out);
    println!("[banks] CODEF 데모 종료로 봄 - 조회 멈춤 · 직접 입력으로 옮김 ({})", why.chars().take(100).collect::<String>());
    Some(out)
}

/// refresh_codef - 상태 (조회할 차례가 아니면 저장된 것 그대로)
pub async fn refresh(data: &Path, http: &reqwest::Client, force: bool) -> Option<Map<String, Value>> {
    let st = load_state(data);
    if crate::pyfmt::truthy(st.get("ended")) {
        return Some(st);
    }
    let r = raw(data)?;
    let orgs: Vec<String> = r.get("orgs").and_then(|v| v.as_array()).cloned().unwrap_or_default().iter().map(|o| s_of(Some(o))).collect();
    let connected = dec(data, &r, "connected_enc").and_then(|v| v.get("id").cloned()).filter(|v| crate::pyfmt::truthy(Some(v)));
    let has_key = dec(data, &r, "codef_enc").map(|k| crate::pyfmt::truthy(k.get("client_id"))).unwrap_or(false);
    let (Some(conn), true, true) = (connected, !orgs.is_empty(), has_key) else { return Some(st) };
    let gap = if force { MIN_GAP_SEC } else { REFRESH_SEC };
    let at = st.get("at").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if now() - at < gap {
        return Some(st);
    }
    let births = dec(data, &r, "birth_enc").and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let old_banks = st.get("banks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut banks: Vec<Value> = vec![];
    for o in &orgs {
        let mut req = json!({"connectedId": conn, "organization": o});
        if let Some(b) = births.get(o).filter(|v| crate::pyfmt::truthy(Some(v))) {
            req["birthDate"] = b.clone();
        }
        match call(data, http, "/v1/kr/bank/p/account/account-list", &req).await {
            Ok(d) => {
                let mut accs = vec![];
                let mut sum = 0.0;
                for a in d.get("resDepositTrust").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                    let cur = a.get("resAccountCurrency").filter(|v| crate::pyfmt::truthy(Some(v))).map(|v| s_of(Some(v))).unwrap_or_else(|| "KRW".into());
                    if cur != "KRW" {
                        continue;
                    }
                    let bal = match a.get("resAccountBalance") { Some(v) if crate::pyfmt::truthy(Some(v)) => crate::pyfmt::float(v)?.ok()?, _ => 0.0 };
                    sum += bal;
                    accs.push(json!({"account": a.get("resAccountDisplay").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or_else(|| a.get("resAccount").cloned().unwrap_or(json!(""))),
                                     "name": a.get("resAccountName").cloned().unwrap_or(json!("")), "balance": bal}));
                }
                let amount = if accs.is_empty() { json!(0) } else { json!(sum) };   // Python sum([]) = 0 (정수)
                banks.push(json!({"organization": o, "name": bank_name(o), "ok": true, "accounts": accs, "amount": amount}));
            }
            Err(e) => {
                let old = old_banks.iter().find(|b| b.get("organization").map(|x| s_of(Some(x))).as_deref() == Some(o.as_str())).cloned();
                let mut b = old.and_then(|v| v.as_object().cloned()).unwrap_or_else(|| json!({"organization": o, "name": bank_name(o), "accounts": [], "amount": 0.0}).as_object().cloned().unwrap());
                b.insert("ok".into(), json!(false));
                b.insert("error".into(), json!(e.chars().take(200).collect::<String>()));
                banks.push(Value::Object(b));
            }
        }
    }
    let n = now() as i64;
    for b in banks.iter_mut() {
        let old_at = old_banks.iter().find(|x| x.get("organization") == b.get("organization")).and_then(|x| x.get("ok_at").cloned()).unwrap_or(json!(0));
        b["ok_at"] = if crate::pyfmt::truthy(b.get("ok")) { json!(n) } else { old_at };
    }
    let mut fail = st.get("fail").and_then(|v| v.as_object().cloned()).unwrap_or_default();
    if !banks.is_empty() && banks.iter().all(|b| !crate::pyfmt::truthy(b.get("ok"))) {
        let errs = banks.iter().map(|b| s_of(b.get("error"))).collect::<Vec<_>>().join(" / ");
        let low = errs.to_lowercase();
        let auth = AUTH_WORDS.iter().any(|w| low.contains(w));
        let fnum = |k: &str| fail.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
        fail = json!({"n": fnum("n") + 1, "auth": if auth { fnum("auth") + 1 } else { 0 }, "last": errs.chars().take(200).collect::<String>()}).as_object().cloned().unwrap();
    } else {
        fail = Map::new();
    }
    let mut out = Map::new();
    out.insert("at".into(), json!(n));
    out.insert("banks".into(), Value::Array(banks));
    out.insert("reminded".into(), st.get("reminded").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!({})));
    out.insert("fail".into(), Value::Object(fail.clone()));
    if !fail.is_empty() && (fail["auth"].as_i64().unwrap_or(0) >= ENDED_AUTH_N || fail["n"].as_i64().unwrap_or(0) >= ENDED_ANY_N) {
        let why = s_of(fail.get("last"));
        return end(data, out, &why);
    }
    save_state(data, &out);
    Some(out)
}

/// banks.summary - {banks: [{name, amount, source, at, ok, error, accounts}], total_krw}
pub async fn summary(data: &Path, http: &reqwest::Client, force: bool) -> Option<Value> {
    let st = refresh(data, http, force).await?;
    let mut out = vec![];
    let at = st.get("at").cloned().unwrap_or(json!(0));
    for b in st.get("banks").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        out.push(json!({"name": b.get("name")?, "amount": b.get("amount").cloned().unwrap_or(json!(0.0)), "source": "codef", "at": at,
                        "ok": b.get("ok").cloned().unwrap_or(json!(true)), "error": b.get("error").cloned().unwrap_or(json!("")),
                        "accounts": b.get("accounts").filter(|v| crate::pyfmt::truthy(Some(v))).cloned().unwrap_or(json!([]))}));
    }
    let r = raw(data)?;
    for m in manual_list(&r)? {
        out.push(json!({"name": m["name"], "amount": m["amount"], "source": if m["via"].as_str() == Some("알림") { "notify" } else { "manual" },
                        "at": m["at"], "ok": true, "error": "", "accounts": []}));
    }
    let mut total = 0.0;
    let mut fl = false;
    for b in &out {
        total += b["amount"].as_f64()?;
        fl |= b["amount"].is_f64();
    }
    let total = if fl { json!(total) } else { json!(total as i64) };   // Python sum - 정수만이면 정수
    Some(json!({"banks": out, "total_krw": total}))
}
