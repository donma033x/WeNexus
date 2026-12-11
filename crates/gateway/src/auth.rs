//! Console accounts: local email+password (argon2id), cookie sessions, OIDC (Authorization Code + PKCE).

use crate::{
    apps::AppRow,
    db::{self, now_ms},
    errors::ApiError,
    p, secure, St,
};
use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use openidconnect::{
    core::{CoreClient, CoreProviderMetadata, CoreResponseType},
    reqwest as oidc_reqwest, AuthenticationFlow, AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

type R<T = Response> = Result<T, ApiError>;

pub const COOKIE: &str = "wg_session";

#[derive(Clone, Debug)]
pub struct Principal {
    pub user_id: Option<String>,
    /// owner or superadmin: console-wide administration.
    pub owner: bool,
    /// Only a superadmin manages owner/superadmin accounts and the login settings. The admin token counts as one.
    pub superadmin: bool,
}

impl Principal {
    pub fn can(&self, app: &AppRow) -> R<()> {
        if self.owner || (self.user_id.is_some() && app.owner_id == self.user_id) {
            Ok(())
        } else {
            Err(ApiError::not_found("应用"))
        }
    }
    pub fn require_superadmin(&self) -> R<()> {
        if self.superadmin {
            Ok(())
        } else {
            Err(ApiError::new(403, "FORBIDDEN", "仅 superadmin 可操作", "owner 只能管理普通成员，管理 owner 账号和登录方式需要 superadmin"))
        }
    }
    pub fn actor(&self) -> String {
        self.user_id.clone().unwrap_or_else(|| "admin-token".into())
    }
    pub fn require_owner(&self) -> R<()> {
        if self.owner {
            Ok(())
        } else {
            Err(ApiError::new(403, "FORBIDDEN", "仅 owner 可操作", ""))
        }
    }
    pub fn owner_filter(&self) -> Option<String> {
        if self.owner {
            None
        } else {
            Some(self.user_id.clone().unwrap_or_default())
        }
    }
}

/// Owner for a newly created app: the caller's own user, or, for the admin token (which has no user), the
/// first superadmin account, so every app belongs to someone and shows in that user's app count.
pub async fn default_owner(st: &St, who: &Principal) -> Option<String> {
    if who.user_id.is_some() {
        return who.user_id.clone();
    }
    st.db
        .one("SELECT id FROM users WHERE role = 'superadmin' AND disabled = 0 ORDER BY created_at ASC LIMIT 1", vec![])
        .await
        .ok()
        .flatten()
        .map(|r| db::s(&r, "id"))
}

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

pub fn cookie_value(h: &HeaderMap, name: &str) -> Option<String> {
    let raw = h.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').filter_map(|kv| kv.trim().split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
}

/// Admin token (automation) or a console session cookie. Cookie requests must carry the CSRF header.
pub async fn principal(st: &St, h: &HeaderMap) -> R<Principal> {
    if let Some(t) = bearer(h) {
        if secure::ct_eq(t.as_bytes(), st.cfg.admin_token.as_bytes()) {
            return Ok(Principal { user_id: None, owner: true, superadmin: true });
        }
        return Err(ApiError::unauthorized());
    }
    let Some(tok) = cookie_value(h, COOKIE) else { return Err(ApiError::unauthorized()) };
    if h.get("x-requested-with").and_then(|v| v.to_str().ok()) != Some("wecom-gateway") {
        return Err(ApiError::new(403, "CSRF", "缺少 X-Requested-With: wecom-gateway 头", "控制台请求必须带这个头"));
    }
    let row = st
        .db
        .one("SELECT u.id, u.role FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ? AND s.expires_at > ? AND u.disabled = 0 AND u.approval = 'approved'", p![secure::sha256(tok.as_bytes()), now_ms()])
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let role = db::s(&row, "role");
    Ok(Principal { user_id: Some(db::s(&row, "id")), owner: role == "owner" || role == "superadmin", superadmin: role == "superadmin" })
}

fn hash_password(pw: &str) -> R<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(pw.as_bytes(), &salt).map(|h| h.to_string()).map_err(ApiError::internal)
}

fn verify_password(pw: &str, stored: &str) -> bool {
    PasswordHash::new(stored).map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok()).unwrap_or(false)
}

fn secure_cookie(st: &St) -> &'static str {
    if st.cfg.public_base.starts_with("https://") {
        "; Secure"
    } else {
        ""
    }
}

async fn create_session(st: &St, user_id: &str) -> R<String> {
    let tok = secure::random_hex(32);
    let now = now_ms();
    st.db.exec("INSERT INTO sessions (token_hash, user_id, expires_at, created_at) VALUES (?,?,?,?)", p![secure::sha256(tok.as_bytes()), user_id, now + st.rt().session_days * 86_400_000, now]).await?;
    let _ = st.db.exec("DELETE FROM sessions WHERE expires_at < ?", p![now]).await;
    Ok(format!("{COOKIE}={tok}; HttpOnly; SameSite=Lax; Path=/; Max-Age={}{}", st.rt().session_days * 86400, secure_cookie(st)))
}

fn user_json(r: &sqlx::any::AnyRow) -> Value {
    json!({"id": db::s(r, "id"), "email": db::s(r, "email"), "role": db::s(r, "role"), "name": db::os(r, "display_name"), "created_at": db::i(r, "created_at")})
}

fn with_cookie(mut resp: Response, cookie: &str) -> Response {
    resp.headers_mut().append(header::SET_COOKIE, cookie.parse().unwrap());
    resp
}

/// Public: what the login page should show.
pub async fn config(State(st): State<St>) -> R {
    let users = st.db.count("SELECT COUNT(*) FROM users", vec![]).await?;
    Ok(Json(json!({
        "local_login": st.rt().local_login_enabled,
        "registration": st.rt().allow_registration || users == 0,
        "first_user": users == 0,
        "oidc": st.oidc().as_ref().map(|o| json!({"name": o.provider_name, "login_url": "/auth/oidc/login"})),
        "wecom": crate::wecom_login::public_view(&st).await,
    }))
    .into_response())
}

#[derive(Deserialize)]
pub struct Creds {
    email: String,
    password: String,
}

fn norm_email(e: &str) -> R<String> {
    let e = e.trim().to_lowercase();
    if e.len() > 200 || !e.contains('@') || e.starts_with('@') || e.ends_with('@') {
        return Err(ApiError::bad("邮箱格式不对", ""));
    }
    Ok(e)
}

pub async fn register(State(st): State<St>, body: axum::body::Bytes) -> R {
    let c: Creds = serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let email = norm_email(&c.email)?;
    if c.password.len() < 10 {
        return Err(ApiError::new(400, "WEAK_PASSWORD", "密码至少 10 位", ""));
    }
    let users = st.db.count("SELECT COUNT(*) FROM users", vec![]).await?;
    if users > 0 && (!st.rt().allow_registration || !st.rt().local_login_enabled) {
        return Err(ApiError::new(403, "REGISTRATION_CLOSED", "注册已关闭", "联系管理员"));
    }
    let id = secure::new_id("usr");
    let role = if users == 0 { "superadmin" } else { "member" };
    // The unique email index arbitrates concurrent registrations; the first user is superadmin.
    let n = st.db.exec("INSERT INTO users (id, email, password_hash, role, created_at) VALUES (?,?,?,?,?) ON CONFLICT DO NOTHING", p![id.clone(), email, hash_password(&c.password)?, role, now_ms()]).await?;
    if n == 0 {
        return Err(ApiError::new(409, "EMAIL_EXISTS", "这个邮箱已注册", ""));
    }
    let cookie = create_session(&st, &id).await?;
    let u = st.db.one("SELECT * FROM users WHERE id = ?", p![&id]).await?.unwrap();
    Ok(with_cookie((StatusCode::CREATED, Json(user_json(&u))).into_response(), &cookie))
}

pub async fn login(State(st): State<St>, body: axum::body::Bytes) -> R {
    if !st.rt().local_login_enabled {
        return Err(ApiError::new(403, "LOCAL_LOGIN_DISABLED", "已禁用账号密码登录", "使用 SSO 登录"));
    }
    let c: Creds = serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let email = c.email.trim().to_lowercase();
    if st.login_throttled(&email) {
        let mut e = ApiError::new(429, "TOO_MANY_ATTEMPTS", "登录失败次数过多", "5 分钟后再试");
        e.retry_after = Some(300);
        return Err(e);
    }
    let row = st.db.one("SELECT * FROM users WHERE email = ?", p![&email]).await?;
    // Always run one verification so unknown emails and wrong passwords cost the same.
    let stored = row.as_ref().map(|r| db::s(r, "password_hash")).unwrap_or_else(|| "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into());
    let ok = verify_password(&c.password, &stored) && row.is_some();
    if !ok {
        st.login_failed(&email);
        return Err(ApiError::new(401, "BAD_CREDENTIALS", "邮箱或密码不对", ""));
    }
    let row = row.unwrap();
    if db::i(&row, "disabled") != 0 {
        return Err(ApiError::new(403, "USER_DISABLED", "账号已被停用", "联系管理员"));
    }
    let cookie = create_session(&st, &db::s(&row, "id")).await?;
    Ok(with_cookie(Json(user_json(&row)).into_response(), &cookie))
}

pub async fn logout(State(st): State<St>, h: HeaderMap) -> R {
    if let Some(tok) = cookie_value(&h, COOKIE) {
        st.db.exec("DELETE FROM sessions WHERE token_hash = ?", p![secure::sha256(tok.as_bytes())]).await?;
    }
    Ok(with_cookie(StatusCode::NO_CONTENT.into_response(), &format!("{COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0")))
}

pub async fn me(State(st): State<St>, h: HeaderMap) -> R {
    let who = principal(&st, &h).await?;
    let pending = if who.owner { st.db.count("SELECT COUNT(*) FROM users WHERE approval = 'pending'", vec![]).await? } else { 0 };
    let Some(uid) = who.user_id else { return Ok(Json(json!({"id": null, "email": "admin-token", "role": "superadmin", "pending": pending})).into_response()) };
    let u = st.db.one("SELECT * FROM users WHERE id = ?", p![&uid]).await?.ok_or_else(ApiError::unauthorized)?;
    let mut j = user_json(&u);
    j["pending"] = json!(pending);
    Ok(Json(j).into_response())
}

// ---------------------------------------------------------------- OIDC

/// Pending / rejected accounts never get a session. Returns the redirect to show instead.
pub(crate) async fn approval_block(st: &St, uid: &str) -> R<Option<Response>> {
    let a = st.db.one("SELECT approval FROM users WHERE id = ?", p![uid]).await?.map(|r| db::s(&r, "approval")).unwrap_or_default();
    Ok(match a.as_str() {
        "approved" => None,
        "pending" => Some(Redirect::to(&format!("{}/?login_pending=1", st.cfg.public_base.trim_end_matches('/'))).into_response()),
        _ => Some(login_redirect(st, "rejected")),
    })
}

/// The user behind a valid session cookie (no CSRF header: used by browser navigations such as "bind WeCom").
pub(crate) async fn session_user(st: &St, h: &HeaderMap) -> Option<String> {
    let tok = cookie_value(h, COOKIE)?;
    let row = st.db.one("SELECT u.id FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ? AND s.expires_at > ? AND u.disabled = 0 AND u.approval = 'approved'", p![secure::sha256(tok.as_bytes()), now_ms()]).await.ok()??;
    Some(db::s(&row, "id"))
}

pub(crate) fn pub_secure_cookie(st: &St) -> &'static str {
    secure_cookie(st)
}
pub(crate) async fn new_session(st: &St, uid: &str) -> R<String> {
    create_session(st, uid).await
}
pub(crate) fn sign(st: &St, payload: &str) -> String {
    sign_state(st, payload)
}
pub(crate) fn open(st: &St, v: &str) -> Option<String> {
    open_state(st, v)
}
pub(crate) fn fail_redirect(st: &St, err: &str) -> Response {
    login_redirect(st, err)
}
pub(crate) fn add_cookie(resp: Response, cookie: &str) -> Response {
    with_cookie(resp, cookie)
}

fn oidc_key(st: &St) -> Vec<u8> {
    let mut k = secure::sha256(&st.cfg.master_keys[&st.keys.current()]);
    k.extend(b"oidc-cookie");
    k
}

fn sign_state(st: &St, payload: &str) -> String {
    format!("{}.{}", hex::encode(payload), secure::hmac_sha256_hex(&oidc_key(st), payload.as_bytes()))
}

fn open_state(st: &St, v: &str) -> Option<String> {
    let (p, sig) = v.split_once('.')?;
    let payload = String::from_utf8(hex::decode(p).ok()?).ok()?;
    if !secure::ct_eq(secure::hmac_sha256_hex(&oidc_key(st), payload.as_bytes()).as_bytes(), sig.as_bytes()) {
        return None;
    }
    Some(payload)
}

fn oidc_fail(msg: &str) -> ApiError {
    ApiError::new(502, "OIDC_ERROR", msg.to_string(), "检查 Issuer / Client ID / Client Secret / 回调地址是否与 IdP 里的配置一致，且服务器能访问 IdP")
}

macro_rules! oidc_client {
    ($st:expr, $cfg:expr, $http:ident, $client:ident) => {
        let $http = oidc_reqwest::ClientBuilder::new().redirect(oidc_reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(10)).build().map_err(ApiError::internal)?;
        let issuer = IssuerUrl::new($cfg.issuer.clone()).map_err(|_| oidc_fail("Issuer 不是合法 URL"))?;
        let meta = CoreProviderMetadata::discover_async(issuer, &$http).await.map_err(|e| oidc_fail(&format!("IdP 发现失败: {e}")))?;
        let $client = CoreClient::from_provider_metadata(meta, ClientId::new($cfg.client_id.clone()), Some(ClientSecret::new($cfg.client_secret.clone())))
            .set_redirect_uri(RedirectUrl::new($cfg.redirect_url.clone()).map_err(|_| oidc_fail("回调地址不是合法 URL"))?);
    };
}

/// Used when saving an OIDC config from the console: the IdP must answer discovery.
pub async fn oidc_check(cfg: &crate::config::OidcCfg) -> R<()> {
    oidc_client!((), cfg, http, client);
    let _ = (&http, &client);
    Ok(())
}

pub async fn oidc_login(State(st): State<St>) -> R {
    let cfg = st.oidc().ok_or_else(|| ApiError::new(404, "OIDC_DISABLED", "未配置 SSO", ""))?;
    oidc_client!(st, cfg, http, client);
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut req = client.authorize_url(AuthenticationFlow::<CoreResponseType>::AuthorizationCode, CsrfToken::new_random, Nonce::new_random);
    for s in &cfg.scopes {
        if s != "openid" {
            req = req.add_scope(Scope::new(s.clone()));
        }
    }
    let (url, csrf, nonce) = req.set_pkce_challenge(challenge).url();
    let _ = &http;
    let payload = format!("{}\n{}\n{}\n{}", csrf.secret(), nonce.secret(), verifier.secret(), now_ms() + 600_000);
    let cookie = format!("wg_oidc={}; HttpOnly; SameSite=Lax; Path=/auth/oidc; Max-Age=600{}", sign_state(&st, &payload), secure_cookie(&st));
    Ok(with_cookie(Redirect::to(url.as_str()).into_response(), &cookie))
}

fn login_redirect(st: &St, err: &str) -> Response {
    Redirect::to(&format!("{}/?login_error={}", st.cfg.public_base.trim_end_matches('/'), err)).into_response()
}

pub async fn oidc_callback(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let cfg = st.oidc().ok_or_else(|| ApiError::new(404, "OIDC_DISABLED", "未配置 SSO", ""))?;
    if q.contains_key("error") {
        return Ok(login_redirect(&st, "idp_denied"));
    }
    let (Some(code), Some(state)) = (q.get("code"), q.get("state")) else { return Ok(login_redirect(&st, "bad_request")) };
    let Some(payload) = cookie_value(&h, "wg_oidc").and_then(|v| open_state(&st, &v)) else { return Ok(login_redirect(&st, "state_missing")) };
    let parts: Vec<&str> = payload.split('\n').collect();
    if parts.len() != 4 || parts[3].parse::<i64>().unwrap_or(0) < now_ms() || !secure::ct_eq(parts[0].as_bytes(), state.as_bytes()) {
        return Ok(login_redirect(&st, "state_mismatch"));
    }
    oidc_client!(st, cfg, http, client);
    let tok = client
        .exchange_code(AuthorizationCode::new(code.clone()))
        .map_err(|e| oidc_fail(&e.to_string()))?
        .set_pkce_verifier(PkceCodeVerifier::new(parts[2].to_string()))
        .request_async(&http)
        .await
        .map_err(|e| oidc_fail(&format!("换取 token 失败: {e}")))?;
    let _ = tok.access_token();
    let idt = tok.id_token().ok_or_else(|| oidc_fail("IdP 没有返回 id_token"))?;
    let nonce = Nonce::new(parts[1].to_string());
    let claims = idt.claims(&client.id_token_verifier(), &nonce).map_err(|e| oidc_fail(&format!("id_token 校验失败: {e}")))?;
    let issuer = claims.issuer().as_str().to_string();
    let sub = claims.subject().as_str().to_string();
    let email = claims.email().map(|e| e.as_str().to_lowercase());
    let verified = claims.email_verified().unwrap_or(false);

    let uid = match resolve_user(&st, &cfg, &issuer, &sub, email.as_deref(), verified).await {
        Ok(u) => u,
        Err(code) => return Ok(login_redirect(&st, code)),
    };
    if st.db.count("SELECT COUNT(*) FROM users WHERE id = ? AND disabled <> 0", p![&uid]).await? > 0 {
        return Ok(login_redirect(&st, "user_disabled"));
    }
    if let Some(r) = approval_block(&st, &uid).await? {
        return Ok(r);
    }
    let cookie = create_session(&st, &uid).await?;
    let mut resp = with_cookie(Redirect::to(&format!("{}/", st.cfg.public_base.trim_end_matches('/'))).into_response(), &cookie);
    resp.headers_mut().append(header::SET_COOKIE, "wg_oidc=; HttpOnly; SameSite=Lax; Path=/auth/oidc; Max-Age=0".parse().unwrap());
    Ok(resp)
}

/// Binding policy: identity match, then (optional) verified-email link, then (optional) auto-create.
async fn resolve_user(st: &St, cfg: &crate::config::OidcCfg, issuer: &str, sub: &str, email: Option<&str>, verified: bool) -> Result<String, &'static str> {
    let e = |_: anyhow::Error| "internal";
    if let Some(r) = st.db.one("SELECT user_id FROM identities WHERE issuer = ? AND sub = ?", p![issuer, sub]).await.map_err(e)? {
        return Ok(db::s(&r, "user_id"));
    }
    let email = email.filter(|_| verified).ok_or("email_unverified")?;
    if !cfg.allowed_domains.is_empty() && !cfg.allowed_domains.iter().any(|d| email.ends_with(&format!("@{d}"))) {
        return Err("domain_not_allowed");
    }
    let now = now_ms();
    if let Some(r) = st.db.one("SELECT id FROM users WHERE email = ?", p![email]).await.map_err(e)? {
        if !cfg.link_by_email {
            return Err("account_exists");
        }
        let uid = db::s(&r, "id");
        st.db.exec("INSERT INTO identities (issuer, sub, user_id, created_at) VALUES (?,?,?,?) ON CONFLICT DO NOTHING", p![issuer, sub, &uid, now]).await.map_err(e)?;
        return Ok(uid);
    }
    if !cfg.auto_create {
        return Err("not_registered");
    }
    let users = st.db.count("SELECT COUNT(*) FROM users", vec![]).await.map_err(e)?;
    let role = if users == 0 {
        "superadmin"
    } else if cfg.admin_emails.iter().any(|a| a == email) {
        "owner"
    } else {
        "member"
    };
    let uid = secure::new_id("usr");
    // '!' is not a valid argon2 hash: this account can only sign in through SSO until a password is set.
    let n = st.db.exec("INSERT INTO users (id, email, password_hash, role, created_at) VALUES (?,?,?,?,?) ON CONFLICT DO NOTHING", p![uid.clone(), email, "!", role, now]).await.map_err(e)?;
    if n == 0 {
        return Err("account_exists");
    }
    st.db.exec("INSERT INTO identities (issuer, sub, user_id, created_at) VALUES (?,?,?,?)", p![issuer, sub, &uid, now]).await.map_err(e)?;
    Ok(uid)
}
