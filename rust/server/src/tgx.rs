//! 💬 텔레그램 보기 명령 중 시세를 물어 계산하는 것 (여러 메시지) - 계산을 다 끝낸 뒤 보냄 (하나라도 실패하면 None → Python 이 원래대로)
//!   /매물대 [종목] [N일] · /날씨 · /시나리오 [종목] · /예측 (보기) · /우위표 [종목] [1h|2h] (services/edge_table.py cmd 의 보기)  - 설정 바꾸기 · 검증 · 경고는 Python

use serde_json::Value;
use std::path::Path;

pub type Msgs = Vec<(String, Option<Value>)>;

fn split(s: &str) -> Vec<String> {
    s.split(crate::tgset::py_space).filter(|x| !x.is_empty()).map(String::from).collect()
}

fn now_s() -> f64 {
    crate::tgev::now_s()
}

/// symbols.groups() 의 key 또는 이름(label)과 같으면 key (대소문자 무시)
pub(crate) fn gkey(st: &Value, word: &str) -> Option<String> {
    let w = word.to_lowercase();
    let groups = match st.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|x| x.is_object() && crate::pyfmt::truthy(x.get("key")) && crate::pyfmt::truthy(x.get("names"))) => a.clone(),
        _ => ["gold:골드", "nasdaq:나스닥", "oil:오일", "btc:비트"].iter().map(|s| { let (k, l) = s.split_once(':').unwrap(); serde_json::json!({"key": k, "label": l}) }).collect(),
    };
    for g in groups {
        let k = g.get("key").map(crate::settings::py_str).unwrap_or_default();
        let l = g.get("label").filter(|v| crate::pyfmt::truthy(Some(v))).map(crate::settings::py_str).unwrap_or_default();
        if w == k.to_lowercase() || w == l.to_lowercase() {
            return Some(k);
        }
    }
    None
}

const EDGE_HELP: &str = "<i>/우위표 - 지금 표 (설정한 종목)\n/우위표 골드 2h - 그 종목 · 시간봉으로 한 번\n/우위표 켜기 · 끄기 - 봉이 마감할 때마다 자동으로\n/우위표 주기 1h | 2h\n/우위표 종목 나스닥 골드\n/우위표 강할때만 · 다보내기 - 합계 ±5 이상일 때만 자동으로 보낼지\n/우위표 검증 [일수] - 지난 1년(기본) 표가 맞았는지 · 칸별 · 내 거래와 비교\n/우위표 경고 - 표와 강하게 반대로 진입하면 ⚠️ (기본 나스닥만 · 켜기 · 끄기 · 기준 4 · 종목)</i>";

fn lock_aid(data: &Path) -> Option<Option<i64>> {
    let c = rusqlite::Connection::open_with_flags(data.join("traderos.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_secs(10));
    match c.query_row("SELECT id FROM accounts WHERE lock_enabled = 1 ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0)) {
        Ok(v) => Some(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Some(None),
        Err(_) => None,
    }
}

async fn edge(data: &Path, http: &reqwest::Client, arg: &str, at: Option<f64>) -> Option<Msgs> {
    let w = split(arg);
    const SET: [&str; 17] = ["켜기", "on", "끄기", "off", "주기", "시간봉", "tf", "강할때만", "strong", "다보내기", "all", "경고", "warn", "검증", "check", "backtest", "종목"];
    if w.first().map(|x| SET.contains(&x.as_str()) || x == "groups").unwrap_or(false) {
        return None;                                   // 설정 바꾸기 · 검증 · 경고는 Python
    }
    let st = crate::settings::get(data).ok()?;
    let mut groups: Option<Vec<String>> = None;
    let mut tf: Option<String> = None;
    for x in &w {
        if let Some(k) = gkey(&st, x) {
            groups.get_or_insert_with(Vec::new).push(k);
        } else {
            let t = x.to_lowercase().replace("시간", "h").replace('분', "m");
            if t == "1h" || t == "2h" {
                tf = Some(t);
            }
        }
    }
    let c = crate::et::cfg(&st);
    let tfk = |t: &str| if t == "2h" { "2시간" } else { "1시간" };
    let status = format!("⏰ 자동 발송 <b>{}</b> · {}봉 마감마다 · {}{}", if c.enabled { "켜짐" } else { "꺼짐" }, tfk(&c.tf), c.groups.join(", "),
                         if c.only_strong { format!(" · 합계 ±{} 이상일 때만", c.strong) } else { String::new() });
    let Some(aid) = lock_aid(data)? else { return Some(vec![("잠금을 켠 계좌가 없어 시세를 못 받아요".into(), None)]) };
    let tf = tf.unwrap_or_else(|| c.tf.clone());
    let mut out: Msgs = vec![];
    for g in groups.unwrap_or_else(|| c.groups.clone()) {
        let now = at.unwrap_or_else(now_s);
        let r = tokio::time::timeout(std::time::Duration::from_secs(60), crate::et::build(data, http, &st, aid, &g, &tf, now, now, &c)).await.ok()?.ok()?;
        out.push((r.0, None));
    }
    if !out.is_empty() {
        out.push((format!("{status}\n{EDGE_HELP}"), None));
    }
    Some(out)
}

/// (소문자 명령 글, 인자) → 보낼 메시지들
pub async fn handle(data: &Path, http: &reqwest::Client, text: &str, arg: &str, at: Option<f64>) -> Option<Msgs> {
    if (text.starts_with("/매물대") || text.starts_with("/zones")) && !text.starts_with("/매물대방") {
        let now = at.unwrap_or_else(now_s);
        let v = crate::zn::cmd_view(data, http, arg, now, now).await?;
        return Some(v.into_iter().map(|t| (t, None)).collect());
    }
    if text.starts_with("/날씨") || text.starts_with("/weather") {
        if !arg.trim_matches(crate::tgset::py_space).is_empty() {
            return None;                               // 켜기 · 끄기 · 시간 · 동네 정하기 · 도움말은 Python
        }
        return Some(vec![(crate::weather::cmd_view(data, http).await?, None)]);
    }
    if text.starts_with("/시나리오") || text.starts_with("/scenario") {
        let w = split(arg);
        const SET: [&str; 8] = ["끄기", "off", "켜기", "on", "시간", "time", "피할구간", "avoid"];
        if w.first().map(|x| SET.contains(&x.as_str())).unwrap_or(false) {
            return None;                               // 켜기 · 끄기 · 시간 · 피할구간은 Python
        }
        let st = crate::settings::get(data).ok()?;
        let gs: Vec<String> = w.iter().filter_map(|x| gkey(&st, x)).collect();
        let t = crate::sc::cmd_text(data, http, if gs.is_empty() { None } else { Some(gs) }, at.unwrap_or_else(now_s)).await?;
        let mut out: Msgs = vec![("🧭 주봉부터 1시간봉까지 보고 있어요…".into(), None)];
        out.push((t.unwrap_or_else(|| "잠금을 켠 계좌가 없어 시세를 못 받아요".into()), None));
        return Some(out);
    }
    if text.starts_with("/예측") || text.starts_with("/forecast") {
        if !split(arg).is_empty() {
            return None;                               // 켜기 · 끄기 · 기록 · 내 예측 넣기는 Python
        }
        let (t, kb) = crate::fc::cmd_view(data, http).await?;
        return Some(vec![(t, Some(kb))]);
    }
    if text.starts_with("/우위표") || text.starts_with("/edge") {
        return edge(data, http, arg, at).await;
    }
    None
}
