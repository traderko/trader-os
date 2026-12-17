"""은행 잔고 - CODEF API(데모, 지원 은행) + 직접 입력 (토스뱅크처럼 지원 안 되는 곳)

  직접 입력 : settings "banks.manual" = [{name, amount(원), at(입력 시각)}]
              관리 화면 '지갑' 탭 · 텔레그램 /잔고 은행 토스 1234000
              금액이 STALE_DAYS(14일) 넘게 그대로면 텔레그램으로 '업데이트할까요?' 한 번 (그 뒤 14일마다)
  CODEF     : codef.io 데모 키 (Client ID · Secret · 공개키) 를 관리 화면에서 넣음 → 암호화해서 settings "banks.codef_enc"
              은행 연결은 인터넷뱅킹 아이디·비밀번호로 한 번 → CODEF 가 주는 연결 아이디(connectedId)만 암호화해 저장
              (은행 비밀번호는 CODEF 공개키로 암호화해서 CODEF 로만 보내고, 이 서버에는 남기지 않음)
              데모는 하루 100회까지라 은행 조회는 1시간에 한 번 (손으로 새로고침해도 10분 안에는 다시 안 부름)
              결과는 data/banks_state.json 에 저장해 두고 그걸 보여 줌
  데모 종료  : 데모는 신청일부터 30일만 됨 (정식은 영업 계약 · 기업용). 끝나면 →
              ① 토큰 · 권한 · 만료 오류로 모든 은행이 ENDED_AUTH_N 번 연속 실패, 또는 이유와 상관없이 ENDED_ANY_N 번(하루) 연속 실패
              ② CODEF 조회를 멈추고, 은행마다 마지막으로 받은 잔액을 '직접 입력' 으로 옮김 (이미 같은 이름이 있으면 그대로 둠)
              ③ 텔레그램으로 한 번 알림 → 그 뒤로는 /잔고 은행 이름 금액 (14일마다 '업데이트할까요?' 는 직접 입력과 같음)
              관리 화면에서 CODEF 키를 다시 넣거나 은행을 다시 연결하면 다시 조회함
"""
from __future__ import annotations

import base64
import json
import os
import time
from urllib.parse import unquote_plus

import httpx

CODEF_OAUTH = "https://oauth.codef.io/oauth/token"
CODEF_API = "https://development.codef.io"          # 데모 (정식은 api.codef.io - 사업자 승인 필요)
REFRESH_SEC = 3600
STALE_DAYS = 14
MIN_GAP_SEC = 600
ENDED_AUTH_N = 3            # 토큰 · 권한 · 만료 오류로 모든 은행 실패가 이만큼 연속 (1시간마다라 3시간) → 데모 종료로 봄
ENDED_ANY_N = 24            # 이유와 상관없이 모든 은행 실패가 이만큼 연속 (하루) → 데모 종료로 봄 (은행 점검은 보통 몇 시간)
AUTH_WORDS = ("토큰", "인증", "권한", "만료", "계약", "서비스", "token", "auth", "401", "403", "expire")
# CODEF 기관 코드 (CODEF 은행 API 명세 2026.11.10 '기관별 개발현황' 기준, 보유계좌 조회 되는 곳)
#   BANKS_ID   : 인터넷뱅킹 아이디·비밀번호로 되는 곳
#   BANKS_CERT : 공동인증서(파일 signCert.der · signPri.key + 인증서 비밀번호)로 되는 곳 - 아이디가 안 되는 은행 포함
#   빠진 곳: K뱅크 (2023 개인뱅킹 웹 종료), 카카오뱅크·토스뱅크 (대상 아님),
#            우리은행 (로그인에 출금계좌 번호·비밀번호 필수 + 문자 인증), 씨티 (문자 인증)
#   국민·대구 등은 생년월일을 요구할 때가 있음 (선택 입력)
BANKS_ID = {
    "0004": "국민", "0088": "신한", "0081": "하나", "0011": "농협", "0003": "기업", "0023": "SC제일",
    "0031": "iM뱅크(대구)", "0037": "전북", "0039": "경남", "0045": "새마을금고", "0071": "우체국",
}
BANKS_CERT = dict(BANKS_ID, **{"0034": "광주", "0032": "부산", "0035": "제주", "0002": "산업", "0007": "수협", "0048": "신협"})
BANKS = BANKS_CERT


# ── 설정 ──
def _raw() -> dict:
    from services.settings_service import get_settings
    return dict(get_settings().get("banks") or {})


def _put(cur: dict) -> None:
    from services.settings_service import update_settings
    update_settings({"banks": cur})


def _enc(obj) -> str:
    from services.crypto import CryptoService
    return CryptoService().encrypt(json.dumps(obj))


def _dec(tok: str):
    from services.crypto import CryptoService
    try:
        return json.loads(CryptoService().decrypt(tok)) if tok else None
    except Exception:
        return None


def cfg() -> dict:
    """화면용 - 키·연결 아이디는 보내지 않음"""
    raw = _raw()
    keys = _dec(raw.get("codef_enc")) or {}
    return {
        "manual": [{"name": m.get("name", ""), "amount": float(m.get("amount") or 0), "at": int(m.get("at") or 0),
                    "via": m.get("via") or ""} for m in raw.get("manual") or []],
        "hook_token": hook_token(),
        "codef": bool(keys.get("client_id")),
        "codef_id": (keys.get("client_id", "")[:6] + "…") if keys.get("client_id") else "",
        "orgs": [{"organization": o, "name": BANKS.get(o, o), "login": "인증서" if (raw.get("org_login") or {}).get(o) == "0" else "아이디"}
                 for o in raw.get("orgs") or []],
        "banks": BANKS, "banks_id": BANKS_ID, "banks_cert": BANKS_CERT,
        "codef_ended": (_load_state().get("ended") or {}).get("at", 0),     # 데모 종료로 조회를 멈춘 시각 (0 = 아님)
    }


def set_manual(items: list[dict]) -> None:
    cur, old = _raw(), {m.get("name"): m for m in _raw().get("manual") or []}
    out = []
    for m in items:
        name = str(m.get("name") or "").strip()[:20]
        if not name:
            continue
        try:
            amt = float(str(m.get("amount")).replace(",", ""))
        except (TypeError, ValueError):
            raise ValueError(f"{name}: 금액이 숫자가 아닙니다")
        prev = old.get(name)
        same = prev and float(prev.get("amount") or 0) == amt
        at = prev["at"] if same and not m.get("touch") else int(time.time())   # 금액이 바뀐 것만 시각 갱신 (알림은 늘 갱신)
        out.append({"name": name, "amount": amt, "at": at, "via": m.get("via") if "via" in m else (prev or {}).get("via", "")})
    cur["manual"] = out
    _put(cur)


def set_manual_one(name: str, amount: float, via: str = "") -> None:
    items = [m for m in cfg()["manual"] if m["name"] != name] + [{"name": name, "amount": amount, "via": via, "touch": bool(via)}]
    set_manual(items)


def hook_token() -> str:
    """폰 알림 받기(/hook/bank) 비밀 값 - 처음 부를 때 만들어 저장"""
    cur = _raw()
    t = cur.get("hook_token")
    if not t:
        import secrets
        t = secrets.token_urlsafe(24)
        cur["hook_token"] = t
        _put(cur)
    return t


def set_codef_keys(client_id: str, client_secret: str, public_key: str) -> None:
    client_id, client_secret, public_key = (client_id or "").strip(), (client_secret or "").strip(), "".join((public_key or "").split())
    if not (client_id and client_secret and public_key):
        raise ValueError("CODEF Client ID · Client Secret · 공개키(Public Key)를 모두 넣어 주세요 (codef.io 마이페이지 → 키 관리, 데모)")
    cur = _raw()
    cur["codef_enc"] = _enc({"client_id": client_id, "client_secret": client_secret, "public_key": public_key})
    _put(cur)
    _token.clear()
    _resume()


def clear_codef() -> None:
    cur = _raw()
    for k in ("codef_enc", "connected_enc", "orgs", "birth_enc", "org_login"):
        cur.pop(k, None)
    _put(cur)
    _token.clear()
    _save_state({})


# ── CODEF 호출 ──
_token: dict = {}


async def _get_token(client: httpx.AsyncClient) -> str:
    if _token.get("exp", 0) > time.time() + 60:
        return _token["tok"]
    keys = _dec(_raw().get("codef_enc")) or {}
    if not keys.get("client_id"):
        raise RuntimeError("CODEF 키가 없습니다")
    auth = base64.b64encode(f"{keys['client_id']}:{keys['client_secret']}".encode()).decode()
    r = await client.post(CODEF_OAUTH, data={"grant_type": "client_credentials", "scope": "read"},
                          headers={"Authorization": f"Basic {auth}"}, timeout=15)
    if r.status_code != 200:
        raise RuntimeError(f"CODEF 토큰 실패 ({r.status_code}) - Client ID · Secret 을 확인하세요")
    j = r.json()
    _token.update(tok=j["access_token"], exp=time.time() + int(j.get("expires_in") or 600000))
    return _token["tok"]


async def _call(client: httpx.AsyncClient, path: str, body: dict) -> dict:
    tok = await _get_token(client)
    r = await client.post(CODEF_API + path, json=body, headers={"Authorization": f"Bearer {tok}"}, timeout=60)
    text = unquote_plus(r.text)                       # CODEF 응답은 URL 인코딩된 JSON
    try:
        j = json.loads(text)
    except ValueError:
        raise RuntimeError(f"CODEF 응답을 읽지 못함 ({r.status_code})")
    res = j.get("result") or {}
    if res.get("code") != "CF-00000":
        extra = ""
        for e in ((j.get("data") or {}).get("errorList") or []):
            extra = f" · {e.get('message') or e.get('code')}"
        raise RuntimeError(f"{res.get('message') or res.get('code')}{extra}")
    return j.get("data") or {}


def _rsa(password: str) -> str:
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric import padding
    keys = _dec(_raw().get("codef_enc")) or {}
    pub = serialization.load_der_public_key(base64.b64decode(keys["public_key"]))
    return base64.b64encode(pub.encrypt(password.encode(), padding.PKCS1v15())).decode()


async def connect_bank(organization: str, login_id: str, password: str, birth: str = "",
                       cert_der: str = "", cert_key: str = "") -> None:
    """은행 하나 연결. 비밀번호·인증서는 CODEF 로만 보내고 이 서버에는 저장하지 않음 (연결 아이디만 남김)
    아이디 방식: login_id + password(인터넷뱅킹)  /  인증서 방식: cert_der · cert_key (파일 내용 base64) + password(인증서 비밀번호)"""
    cert = bool(cert_der or cert_key)
    if organization not in (BANKS_CERT if cert else BANKS_ID):
        raise ValueError("이 은행은 " + ("인증서로 연결할 수 없습니다" if cert else "아이디로 안 됩니다 - 인증서 방식으로 연결하세요"))
    if cert:
        try:
            der, key = base64.b64decode(cert_der, validate=True), base64.b64decode(cert_key, validate=True)
        except Exception:
            raise ValueError("인증서 파일을 읽지 못했습니다")
        if not (100 < len(der) < 20000 and 100 < len(key) < 20000):
            raise ValueError("signCert.der · signPri.key 파일이 맞는지 확인하세요")
        if not password:
            raise ValueError("인증서 비밀번호를 넣어 주세요")
        acc = {"countryCode": "KR", "businessType": "BK", "clientType": "P", "organization": organization,
               "loginType": "0", "derFile": cert_der, "keyFile": cert_key, "password": _rsa(password)}
    else:
        if not login_id or not password:
            raise ValueError("인터넷뱅킹 아이디와 비밀번호를 넣어 주세요")
        acc = {"countryCode": "KR", "businessType": "BK", "clientType": "P", "organization": organization,
               "loginType": "1", "id": login_id, "password": _rsa(password)}
    birth = "".join(ch for ch in (birth or "") if ch.isdigit())
    if birth:
        if len(birth) != 8:
            raise ValueError("생년월일은 YYYYMMDD 8자리로 넣어 주세요")
        acc["birthDate"] = birth
    cur = _raw()
    connected = (_dec(cur.get("connected_enc")) or {}).get("id")
    async with httpx.AsyncClient() as client:
        if connected:
            d = await _call(client, "/v1/account/add", {"connectedId": connected, "accountList": [acc]})
        else:
            d = await _call(client, "/v1/account/create", {"accountList": [acc]})
            connected = d.get("connectedId")
            if not connected:
                raise RuntimeError("CODEF 가 연결 아이디를 주지 않았습니다")
    cur = _raw()
    cur["connected_enc"] = _enc({"id": connected})
    cur["orgs"] = sorted(set((cur.get("orgs") or []) + [organization]))
    cur["org_login"] = dict(cur.get("org_login") or {}, **{organization: acc["loginType"]})
    if birth:
        b = _dec(cur.get("birth_enc")) or {}
        b[organization] = birth
        cur["birth_enc"] = _enc(b)                    # 조회 때도 생년월일을 달라는 은행이 있어 (암호화해서) 둠
    _put(cur)
    _resume()
    _save_state(dict(_load_state(), at=0))            # 다음 조회를 바로


async def disconnect_bank(organization: str) -> None:
    cur = _raw()
    connected = (_dec(cur.get("connected_enc")) or {}).get("id")
    if connected:
        try:
            async with httpx.AsyncClient() as client:
                await _call(client, "/v1/account/delete", {"connectedId": connected, "accountList": [
                    {"countryCode": "KR", "businessType": "BK", "clientType": "P", "organization": organization,
                     "loginType": (cur.get("org_login") or {}).get(organization, "1")}]})
        except Exception:
            pass
    cur["orgs"] = [o for o in cur.get("orgs") or [] if o != organization]
    cur["org_login"] = {k: v for k, v in (cur.get("org_login") or {}).items() if k != organization}
    _put(cur)
    st = _load_state()
    st["banks"] = [b for b in st.get("banks") or [] if b.get("organization") != organization]
    _save_state(st)


# ── 조회 결과 (하루 100회 제한 때문에 저장해 두고 씀) ──
def _state_path() -> str:
    from services.settings_service import DATA_DIR
    return os.path.join(DATA_DIR, "banks_state.json")


def _load_state() -> dict:
    try:
        with open(_state_path(), encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def _save_state(st: dict) -> None:
    try:
        tmp = _state_path() + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(st, f, ensure_ascii=False)
        os.replace(tmp, _state_path())
    except OSError:
        pass


def _resume() -> None:
    """키를 다시 넣거나 은행을 다시 연결함 → 데모 종료 표시를 지우고 다시 조회"""
    st = _load_state()
    if st.get("ended") or st.get("fail"):
        st.pop("ended", None)
        st.pop("fail", None)
        st["at"] = 0
        _save_state(st)


def _end(st: dict, why: str) -> dict:
    """데모 종료 - 조회를 멈추고 은행마다 마지막 잔액을 직접 입력으로 옮김"""
    names = {m["name"] for m in cfg()["manual"]}
    moved = []
    items = list(cfg()["manual"])
    for b in st.get("banks") or []:
        name = b.get("name") or b.get("organization")
        if not name or name in names:
            continue
        items.append({"name": name, "amount": float(b.get("amount") or 0)})
        moved.append({"name": name, "amount": float(b.get("amount") or 0), "at": int(b.get("ok_at") or st.get("ok_at") or 0)})
        names.add(name)
    if moved:
        set_manual(items)
    st = {"at": int(time.time()), "banks": [], "reminded": st.get("reminded") or {},
          "ended": {"at": int(time.time()), "why": why[:200], "moved": moved, "notified": False}}
    _save_state(st)
    print(f"[banks] CODEF 데모 종료로 봄 - 조회 멈춤 · 직접 입력으로 옮김 {[m['name'] for m in moved]} ({why[:100]})")
    return st


async def refresh_codef(force: bool = False) -> dict:
    st = _load_state()
    if st.get("ended"):                                   # 데모 종료 - 더 부르지 않음 (키 · 연결을 다시 하면 _resume)
        return st
    raw = _raw()
    orgs = raw.get("orgs") or []
    connected = (_dec(raw.get("connected_enc")) or {}).get("id")
    if not (orgs and connected and (_dec(raw.get("codef_enc")) or {}).get("client_id")):
        return st
    gap = MIN_GAP_SEC if force else REFRESH_SEC
    if time.time() - st.get("at", 0) < gap:
        return st
    banks = []
    async with httpx.AsyncClient() as client:
        for o in orgs:
            try:
                req = {"connectedId": connected, "organization": o}
                birth = (_dec(raw.get("birth_enc")) or {}).get(o)
                if birth:
                    req["birthDate"] = birth
                d = await _call(client, "/v1/kr/bank/p/account/account-list", req)
                accs = [{"account": a.get("resAccountDisplay") or a.get("resAccount", ""), "name": a.get("resAccountName", ""),
                         "balance": float(a.get("resAccountBalance") or 0)}
                        for a in d.get("resDepositTrust") or [] if (a.get("resAccountCurrency") or "KRW") == "KRW"]   # 원화 예금·신탁만
                banks.append({"organization": o, "name": BANKS.get(o, o), "ok": True, "accounts": accs,
                              "amount": sum(a["balance"] for a in accs)})
            except Exception as e:
                old = next((b for b in st.get("banks") or [] if b.get("organization") == o), None)
                banks.append(dict(old or {"organization": o, "name": BANKS.get(o, o), "accounts": [], "amount": 0.0},
                                  ok=False, error=str(e)[:200]))
    now = int(time.time())
    for b in banks:                                       # 마지막으로 잘 받은 시각 (직접 입력으로 옮길 때 알려 줌)
        old = next((x for x in st.get("banks") or [] if x.get("organization") == b["organization"]), {})
        b["ok_at"] = now if b.get("ok") else old.get("ok_at", 0)
    fail = dict(st.get("fail") or {})
    if banks and all(not b.get("ok") for b in banks):
        errs = " / ".join(b.get("error", "") for b in banks)
        auth = any(w in errs.lower() for w in AUTH_WORDS)
        fail = {"n": int(fail.get("n", 0)) + 1, "auth": int(fail.get("auth", 0)) + 1 if auth else 0, "last": errs[:200]}
    else:
        fail = {}
    st = {"at": now, "banks": banks, "reminded": st.get("reminded") or {}, "fail": fail}
    if fail and (fail["auth"] >= ENDED_AUTH_N or fail["n"] >= ENDED_ANY_N):
        return _end(st, fail["last"])
    _save_state(st)
    return st


async def summary(force: bool = False) -> dict:
    """{'banks': [{name, amount, source, at, ok, error, accounts}], 'total_krw'}"""
    st = await refresh_codef(force)
    out = []
    for b in st.get("banks") or []:
        out.append({"name": b["name"], "amount": b.get("amount", 0.0), "source": "codef", "at": st.get("at", 0),
                    "ok": b.get("ok", True), "error": b.get("error", ""), "accounts": b.get("accounts") or []})
    for m in cfg()["manual"]:
        out.append({"name": m["name"], "amount": m["amount"], "source": "notify" if m.get("via") == "알림" else "manual",
                    "at": m["at"], "ok": True, "error": "", "accounts": []})
    return {"banks": out, "total_krw": sum(b["amount"] for b in out)}


async def stale_reminders(send) -> None:
    """직접 입력한 은행 잔액이 오래됐으면 알림 (wallets.loop 에서 5분마다 부름) · CODEF 데모 종료 알림 한 번"""
    st = _load_state()
    end = st.get("ended")
    if end and not end.get("notified"):
        from datetime import datetime
        from zoneinfo import ZoneInfo
        kst = ZoneInfo("Asia/Seoul")
        lines = ["🏦 <b>CODEF 데모가 끝나서 은행 자동 조회를 멈췄어요</b> (데모는 30일만 · 정식은 기업용 계약)"]
        for m in end.get("moved") or []:
            when = datetime.fromtimestamp(m["at"], kst).strftime("%m/%d %H:%M") + " 기준" if m.get("at") else "마지막 값"
            lines.append(f"• {m['name']} {m['amount']:,.0f}원 ({when}) → 직접 입력으로 옮겼어요")
        lines.append("앞으로 바뀌면 <code>/잔고 은행 이름 금액</code> (예: <code>/잔고 은행 전북 1234000</code>). "
                     f"{STALE_DAYS}일 넘게 그대로면 한 번 물어볼게요.")
        try:
            await send("\n".join(lines))
            end["notified"] = True
            st["ended"] = end
            _save_state(st)
        except Exception as e:
            print(f"[banks] 데모 종료 알림 실패: {e}")
    rem = st.get("reminded") or {}
    now = time.time()
    changed = False
    for m in cfg()["manual"]:
        age = now - (m["at"] or now)
        if age < STALE_DAYS * 86400:
            continue
        if now - rem.get(m["name"], 0) < STALE_DAYS * 86400:
            continue
        rem[m["name"]] = now
        changed = True
        await send(f"🏦 <b>{m['name']}</b> 잔액을 {int(age // 86400)}일째 그대로 두셨어요 ({m['amount']:,.0f}원).\n"
                   f"바뀌었으면 <code>/잔고 은행 {m['name']} 금액</code> 으로 알려 주세요. 그대로면 무시하셔도 됩니다.")
    if changed:
        st = _load_state()
        st["reminded"] = rem
        _save_state(st)
