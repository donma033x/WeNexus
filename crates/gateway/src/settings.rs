//! Runtime settings editable from the console (stored in the `settings` table, override env defaults),
//! plus owner-only user management, audit log and a read-only system view.
use crate::{auth::principal, db, errors::ApiError, p, St};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

type R<T = Response> = Result<T, ApiError>;

#[derive(Clone, Debug, Serialize)]
pub struct Runtime {
    pub allow_registration: bool,
    pub local_login_enabled: bool,
    pub media_retention_days: i64,
    pub recipient_limit_per_min: usize,
    pub login_max_fails: usize,
    pub session_days: i64,
}

impl Runtime {
    pub async fn load(db: &db::Db, has_oidc: bool, cfg: &crate::config::Config) -> Runtime {
        let mut r = Runtime {
            allow_registration: cfg.allow_registration,
            local_login_enabled: cfg.local_login_enabled,
            media_retention_days: (cfg.media_retention_secs / 86400).max(0),
            recipient_limit_per_min: cfg.recipient_limit_per_min,
            login_max_fails: 10,
            session_days: 7,
        };
        if let Ok(rows) = db.all("SELECT k, v FROM settings", vec![]).await {
            for row in rows {
                let (k, v) = (db::s(&row, "k"), db::s(&row, "v"));
                match k.as_str() {
                    "allow_registration" => r.allow_registration = v == "1",
                    "local_login_enabled" => r.local_login_enabled = v == "1",
                    "media_retention_days" => r.media_retention_days = v.parse().unwrap_or(r.media_retention_days),
                    "recipient_limit_per_min" => r.recipient_limit_per_min = v.parse().unwrap_or(r.recipient_limit_per_min),
                    "login_max_fails" => r.login_max_fails = v.parse().unwrap_or(r.login_max_fails),
                    "session_days" => r.session_days = v.parse().unwrap_or(r.session_days),
                    _ => {}
                }
            }
        }
        // Never lock everyone out: local login stays on unless SSO is configured.
        if !has_oidc {
            r.local_login_enabled = true;
        }
        r
    }
}

pub async fn get(State(st): State<St>, h: HeaderMap) -> R {
    principal(&st, &h).await?.require_owner()?;
    Ok(Json(json!({"settings": st.rt(), "oidc_configured": st.oidc().is_some()})).into_response())
}

fn int(b: &Value, k: &str, lo: i64, hi: i64) -> R<Option<i64>> {
    match b.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v.as_i64().ok_or_else(|| ApiError::bad(format!("{k} 必须是整数"), ""))?;
            if n < lo || n > hi {
                return Err(ApiError::bad(format!("{k} 取值范围 {lo}..{hi}"), ""));
            }
            Ok(Some(n))
        }
    }
}

fn boolean(b: &Value, k: &str) -> R<Option<bool>> {
    match b.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| ApiError::bad(format!("{k} 必须是 true/false"), "")),
    }
}

pub async fn put(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    let b: Value = serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let old = serde_json::to_value(st.rt()).unwrap_or_default();
    let mut r = st.rt();
    let mut changed: Vec<(&str, String)> = vec![];
    if let Some(v) = boolean(&b, "allow_registration")? {
        r.allow_registration = v;
        changed.push(("allow_registration", (v as i32).to_string()));
    }
    if let Some(v) = boolean(&b, "local_login_enabled")? {
        if !v && st.oidc().is_none() {
            return Err(ApiError::new(409, "OIDC_REQUIRED", "未配置 SSO 时不能关闭本地登录", "先配置 OIDC_* 环境变量并重启"));
        }
        r.local_login_enabled = v;
        changed.push(("local_login_enabled", (v as i32).to_string()));
    }
    if let Some(v) = int(&b, "media_retention_days", 0, 3650)? {
        r.media_retention_days = v;
        changed.push(("media_retention_days", v.to_string()));
    }
    if let Some(v) = int(&b, "recipient_limit_per_min", 1, 10000)? {
        r.recipient_limit_per_min = v as usize;
        changed.push(("recipient_limit_per_min", v.to_string()));
    }
    if let Some(v) = int(&b, "login_max_fails", 3, 1000)? {
        r.login_max_fails = v as usize;
        changed.push(("login_max_fails", v.to_string()));
    }
    if let Some(v) = int(&b, "session_days", 1, 90)? {
        r.session_days = v;
        changed.push(("session_days", v.to_string()));
    }
    for (k, v) in &changed {
        st.db.exec("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v", p![*k, v.clone()]).await?;
    }
    st.set_rt(r.clone());
    let new = serde_json::to_value(&r).unwrap_or_default();
    for (k, v) in changed.iter().filter(|(k, _)| old[*k] != new[*k]) {
        crate::apps::audit(&st.db, &who.actor(), "settings.update", &format!("{k}={v}")).await;
    }
    Ok(Json(json!({"settings": r})).into_response())
}

/// Read-only view of the settings that only the environment can change. Never includes secrets.
pub async fn system(State(st): State<St>, h: HeaderMap) -> R {
    principal(&st, &h).await?.require_owner()?;
    let c = &st.cfg;
    let oidc = st.oidc().map(|o| {
        json!({"issuer": o.issuer, "client_id": o.client_id, "redirect_url": o.redirect_url, "scopes": o.scopes, "provider_name": o.provider_name,
        "allowed_email_domains": o.allowed_domains, "admin_emails": o.admin_emails, "auto_create": o.auto_create, "link_by_email": o.link_by_email})
    });
    Ok(Json(json!({
        "public_base": c.public_base, "listen": c.listen, "database": if c.database_url.starts_with("postgres") { "postgres" } else { "sqlite" },
        "media_dir": c.media_dir.to_string_lossy(), "wecom_base": c.wecom_base, "wecom_timeout_secs": c.wecom_timeout_secs,
        "workers": c.workers, "max_attempts": c.max_attempts, "backoff_secs": c.backoff, "lease_secs": c.lease_secs,
        "hook_max_attempts": c.hook_max_attempts, "hook_backoff_secs": c.hook_backoff, "oidc_source": oidc_source(&st).await, "sync_wait_max_secs": c.sync_wait_max_secs,
        "master_key_versions": c.master_keys.keys().collect::<Vec<_>>(), "current_key_version": st.keys.current(),
        "oidc": oidc, "https": c.public_base.starts_with("https://"), "egress_ip": egress_ip(&st).await,
        "env_only_note": "这些项由环境变量控制，修改后需重启",
    }))
    .into_response())
}

/// Outbound IP of this host, cached 10 min. What to paste into 企业微信可信 IP when a 60020 hits.
async fn egress_ip(st: &St) -> Value {
    if let Some((ip, at)) = st.egress.lock().unwrap().clone() {
        if at.elapsed() < std::time::Duration::from_secs(600) {
            return json!(ip);
        }
    }
    let resp = st.http.get("https://api.ipify.org").send().await;
    let ip = match resp {
        Ok(r) => match r.text().await {
            Ok(t) => {
                let t = t.trim().to_string();
                // Only accept a plausible IP literal; never pass a weird body through to the console.
                if t.len() <= 45 && t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'.' || b == b':') {
                    Some(t)
                } else {
                    None
                }
            }
            Err(_) => None,
        },
        Err(_) => None,
    };
    if let Some(ip) = &ip {
        *st.egress.lock().unwrap() = Some((ip.clone(), std::time::Instant::now()));
    }
    json!(ip)
}

pub async fn users(State(st): State<St>, h: HeaderMap) -> R {
    principal(&st, &h).await?.require_owner()?;
    let rows = st
        .db
        .all(
            "SELECT u.id, u.email, u.role, u.disabled, u.approval, u.display_name, u.created_at, (SELECT COUNT(*) FROM apps a WHERE a.owner_id = u.id) AS apps, (CASE WHEN u.password_hash = '!' THEN 0 ELSE 1 END) AS has_password, (SELECT COUNT(*) FROM identities i WHERE i.user_id = u.id AND i.issuer LIKE 'wecom:%') AS wecom FROM users u ORDER BY u.created_at",
            vec![],
        )
        .await?;
    let owned = st.db.all("SELECT id, name, owner_id FROM apps WHERE owner_id IS NOT NULL ORDER BY created_at", vec![]).await?;
    let l: Vec<Value> = rows
        .iter()
        .map(|r| json!({"app_list": owned.iter().filter(|a| db::os(a, "owner_id").as_deref() == Some(db::s(r, "id").as_str())).map(|a| json!({"id": db::s(a, "id"), "name": db::s(a, "name")})).collect::<Vec<_>>(), "id": db::s(r, "id"), "email": db::s(r, "email"), "name": db::os(r, "display_name"), "role": db::s(r, "role"), "approval": db::s(r, "approval"), "disabled": db::i(r, "disabled") != 0, "created_at": db::i(r, "created_at"), "apps": db::i(r, "apps"), "has_password": db::i(r, "has_password") != 0, "wecom": db::i(r, "wecom") != 0}))
        .collect();
    Ok(Json(json!({"users": l})).into_response())
}

fn privileged(role: &str) -> bool {
    role == "owner" || role == "superadmin"
}

/// Enabled, approved superadmins other than `except`.
async fn other_superadmins(st: &St, except: &str) -> R<i64> {
    Ok(st.db.count("SELECT COUNT(*) FROM users WHERE role = 'superadmin' AND disabled = 0 AND approval = 'approved' AND id <> ?", p![except]).await?)
}

fn last_superadmin() -> ApiError {
    ApiError::new(409, "LAST_SUPERADMIN", "至少要保留一个启用的 superadmin", "先把另一个账号设为 superadmin，再降级或停用这个")
}

pub async fn user_patch(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    let b: Value = serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let u = st.db.one("SELECT * FROM users WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("用户"))?;
    let old_role = db::s(&u, "role");
    let was_active_super = old_role == "superadmin" && db::i(&u, "disabled") == 0 && db::s(&u, "approval") == "approved";
    let mut role = old_role.clone();
    let mut disabled = db::i(&u, "disabled") != 0;
    if let Some(r) = b.get("role").and_then(Value::as_str) {
        if !matches!(r, "superadmin" | "owner" | "member") {
            return Err(ApiError::bad("role 只能是 superadmin、owner 或 member", ""));
        }
        role = r.into();
    }
    if let Some(d) = b.get("disabled").and_then(Value::as_bool) {
        disabled = d;
    }
    // Only a superadmin touches owner/superadmin accounts, or hands those roles out.
    if privileged(&old_role) || privileged(&role) {
        who.require_superadmin()?;
    }
    if was_active_super && (role != "superadmin" || disabled) && other_superadmins(&st, &id).await? == 0 {
        return Err(last_superadmin());
    }
    st.db.exec("UPDATE users SET role = ?, disabled = ? WHERE id = ?", p![role.clone(), disabled as i64, &id]).await?;
    if disabled || role != old_role {
        st.db.exec("DELETE FROM sessions WHERE user_id = ?", p![&id]).await?;
    }
    crate::apps::audit(&st.db, &who.actor(), "user.update", &format!("{id} role={role} disabled={disabled}")).await;
    Ok(Json(json!({"id": id, "role": role, "disabled": disabled})).into_response())
}

pub async fn user_delete(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    let u = st.db.one("SELECT * FROM users WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("用户"))?;
    let role = db::s(&u, "role");
    if privileged(&role) {
        who.require_superadmin()?;
    }
    if role == "superadmin" && db::i(&u, "disabled") == 0 && db::s(&u, "approval") == "approved" && other_superadmins(&st, &id).await? == 0 {
        return Err(last_superadmin());
    }
    if st.db.count("SELECT COUNT(*) FROM apps WHERE owner_id = ?", p![&id]).await? > 0 {
        return Err(ApiError::new(409, "USER_HAS_APPS", "该用户名下还有应用", "先删除应用，或停用该用户"));
    }
    st.db.exec("DELETE FROM sessions WHERE user_id = ?", p![&id]).await?;
    st.db.exec("DELETE FROM identities WHERE user_id = ?", p![&id]).await?;
    st.db.exec("DELETE FROM users WHERE id = ?", p![&id]).await?;
    crate::apps::audit(&st.db, &who.actor(), "user.delete", &id).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Approve a pending (or previously rejected) account. owner may approve members; granting owner needs superadmin.
pub async fn user_approve(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    let b: Value = if body.is_empty() { json!({}) } else { serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))? };
    let role = b.get("role").and_then(Value::as_str).unwrap_or("member");
    if !matches!(role, "member" | "owner") {
        return Err(ApiError::bad("审批时 role 只能是 member 或 owner", ""));
    }
    if role == "owner" {
        who.require_superadmin()?;
    }
    let u = st.db.one("SELECT approval FROM users WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("用户"))?;
    if db::s(&u, "approval") == "approved" {
        return Err(ApiError::new(409, "ALREADY_APPROVED", "该用户已经是通过状态", ""));
    }
    st.db.exec("UPDATE users SET approval = 'approved', role = ? WHERE id = ?", p![role, &id]).await?;
    crate::apps::audit(&st.db, &who.actor(), "user.approve", &format!("{id} role={role}")).await;
    let st2 = st.clone();
    let id2 = id.clone();
    tokio::spawn(async move { crate::wecom_login::notify_decision(&st2, &id2, true).await });
    Ok(Json(json!({"id": id, "role": role, "approval": "approved"})).into_response())
}

pub async fn user_reject(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    let u = st.db.one("SELECT approval, role FROM users WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("用户"))?;
    if db::s(&u, "approval") == "approved" {
        return Err(ApiError::new(409, "ALREADY_APPROVED", "已通过的用户请用停用或删除", ""));
    }
    st.db.exec("UPDATE users SET approval = 'rejected' WHERE id = ?", p![&id]).await?;
    st.db.exec("DELETE FROM sessions WHERE user_id = ?", p![&id]).await?;
    crate::apps::audit(&st.db, &who.actor(), "user.reject", &id).await;
    let st2 = st.clone();
    let id2 = id.clone();
    tokio::spawn(async move { crate::wecom_login::notify_decision(&st2, &id2, false).await });
    Ok(Json(json!({"id": id, "approval": "rejected"})).into_response())
}

pub async fn audit(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    principal(&st, &h).await?.require_owner()?;
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(100).clamp(1, 500);
    let rows = st.db.all(&format!("SELECT * FROM audit_log ORDER BY created_at DESC LIMIT {limit}"), vec![]).await?;
    let l: Vec<Value> = rows.iter().map(|r| json!({"id": db::s(r, "id"), "actor": db::os(r, "actor"), "action": db::s(r, "action"), "target": db::os(r, "target"), "created_at": db::i(r, "created_at")})).collect();
    Ok(Json(json!({"audit": l})).into_response())
}

// ---------------------------------------------------------------- OIDC config (stored in DB, hot-reloaded)

use crate::config::OidcCfg;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct StoredOidc {
    enabled: bool,
    issuer: String,
    client_id: String,
    client_secret_enc: String,
    key_version: i64,
    redirect_url: String,
    scopes: Vec<String>,
    provider_name: String,
    allowed_domains: Vec<String>,
    admin_emails: Vec<String>,
    auto_create: bool,
    link_by_email: bool,
}

async fn stored(db: &db::Db) -> Option<StoredOidc> {
    let r = db.one("SELECT v FROM settings WHERE k = 'oidc'", vec![]).await.ok()??;
    serde_json::from_str(&db::s(&r, "v")).ok()
}

/// The DB entry (set from the console) wins over the environment. A stored entry with enabled=false turns SSO off.
pub async fn load_oidc(db: &db::Db, keys: &crate::secure::Keys, cfg: &crate::config::Config) -> Option<OidcCfg> {
    let Some(s) = stored(db).await else { return cfg.oidc.clone() };
    if !s.enabled {
        return None;
    }
    let secret = keys.decrypt_string(s.key_version, &hex::decode(&s.client_secret_enc).ok()?, "oidc_secret", "oidc").ok()?;
    Some(OidcCfg {
        issuer: s.issuer,
        client_id: s.client_id,
        client_secret: secret,
        redirect_url: s.redirect_url,
        scopes: s.scopes,
        provider_name: s.provider_name,
        allowed_domains: s.allowed_domains,
        admin_emails: s.admin_emails,
        auto_create: s.auto_create,
        link_by_email: s.link_by_email,
    })
}

async fn oidc_source(st: &St) -> &'static str {
    match stored(&st.db).await {
        Some(s) if s.enabled => "console",
        Some(_) => "console-disabled",
        None if st.cfg.oidc.is_some() => "env",
        None => "none",
    }
}

fn oidc_view(o: &OidcCfg) -> Value {
    json!({"issuer": o.issuer, "client_id": o.client_id, "client_secret_set": !o.client_secret.is_empty(), "redirect_url": o.redirect_url, "scopes": o.scopes,
        "provider_name": o.provider_name, "allowed_domains": o.allowed_domains, "admin_emails": o.admin_emails, "auto_create": o.auto_create, "link_by_email": o.link_by_email})
}

pub async fn oidc_get(State(st): State<St>, h: HeaderMap) -> R {
    principal(&st, &h).await?.require_owner()?;
    let default_redirect = format!("{}/auth/oidc/callback", st.cfg.public_base.trim_end_matches('/'));
    Ok(Json(json!({"source": oidc_source(&st).await, "config": st.oidc().as_ref().map(oidc_view), "default_redirect_url": default_redirect})).into_response())
}

fn list(b: &Value, k: &str) -> Option<Vec<String>> {
    let v = b.get(k)?;
    let items: Vec<String> = match v {
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Value::String(s) => s.split(|c: char| c == ',' || c == ' ' || c == '\n').map(String::from).collect(),
        _ => return None,
    };
    Some(items.into_iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect())
}

pub(crate) fn http_ok(u: &str, what: &str) -> R<()> {
    let url = url::Url::parse(u).map_err(|_| ApiError::bad(format!("{what} 不是合法 URL"), ""))?;
    let local = matches!(url.host_str(), Some("localhost") | Some("127.0.0.1") | Some("[::1]"));
    if url.scheme() == "https" || (url.scheme() == "http" && local) {
        Ok(())
    } else {
        Err(ApiError::bad(format!("{what} 必须是 https 地址（本机调试可用 http://localhost）"), ""))
    }
}

/// Save (or disable) SSO from the console. The IdP must answer discovery before anything is stored, and the
/// change takes effect immediately.
pub async fn oidc_put(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    let b: Value = serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let old = stored(&st.db).await;
    let cur = st.oidc();
    let get_s = |k: &str, d: String| b.get(k).and_then(Value::as_str).map(|s| s.trim().to_string()).unwrap_or(d);
    if b.get("enabled").and_then(Value::as_bool) == Some(false) {
        if let Some(o) = &cur {
            // keep the values so it can be switched back on, but SSO is off
            let ver = st.keys.current();
            let s = StoredOidc { enabled: false, issuer: o.issuer.clone(), client_id: o.client_id.clone(), client_secret_enc: hex::encode(st.keys.encrypt(ver, o.client_secret.as_bytes(), "oidc_secret", "oidc")), key_version: ver, redirect_url: o.redirect_url.clone(), scopes: o.scopes.clone(), provider_name: o.provider_name.clone(), allowed_domains: o.allowed_domains.clone(), admin_emails: o.admin_emails.clone(), auto_create: o.auto_create, link_by_email: o.link_by_email };
            st.db.exec("INSERT INTO settings (k, v) VALUES ('oidc', ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v", p![serde_json::to_string(&s).unwrap()]).await?;
        } else {
            st.db.exec("INSERT INTO settings (k, v) VALUES ('oidc', ?) ON CONFLICT (k) DO NOTHING", p![json!({"enabled": false, "issuer": "", "client_id": "", "client_secret_enc": "", "key_version": st.keys.current(), "redirect_url": "", "scopes": [], "provider_name": "SSO", "allowed_domains": [], "admin_emails": [], "auto_create": true, "link_by_email": false}).to_string()]).await?;
        }
        st.set_oidc(None);
        let mut r = st.rt();
        if !r.local_login_enabled {
            r.local_login_enabled = true;
            st.db.exec("INSERT INTO settings (k, v) VALUES ('local_login_enabled', '1') ON CONFLICT (k) DO UPDATE SET v = excluded.v", vec![]).await?;
            st.set_rt(r);
        }
        crate::apps::audit(&st.db, &who.actor(), "oidc.disable", "").await;
        return Ok(Json(json!({"source": oidc_source(&st).await, "config": null, "local_login_forced_on": true})).into_response());
    }
    let base = cur.clone();
    let issuer = get_s("issuer", base.as_ref().map(|o| o.issuer.clone()).unwrap_or_default());
    let client_id = get_s("client_id", base.as_ref().map(|o| o.client_id.clone()).unwrap_or_default());
    let secret = match b.get("client_secret").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None => base.as_ref().map(|o| o.client_secret.clone()).unwrap_or_default(),
    };
    if issuer.is_empty() || client_id.is_empty() || secret.is_empty() {
        return Err(ApiError::bad("issuer、client_id、client_secret 都要填", ""));
    }
    http_ok(&issuer, "issuer")?;
    let redirect_url = {
        let r = get_s("redirect_url", base.as_ref().map(|o| o.redirect_url.clone()).unwrap_or_default());
        if r.is_empty() { format!("{}/auth/oidc/callback", st.cfg.public_base.trim_end_matches('/')) } else { r }
    };
    http_ok(&redirect_url, "redirect_url")?;
    let scopes = list(&b, "scopes").or_else(|| base.as_ref().map(|o| o.scopes.clone())).unwrap_or_else(|| vec!["openid".into(), "email".into(), "profile".into()]);
    let new = OidcCfg {
        issuer,
        client_id,
        client_secret: secret,
        redirect_url,
        scopes: if scopes.iter().any(|s| s == "openid") { scopes } else { std::iter::once("openid".to_string()).chain(scopes).collect() },
        provider_name: get_s("provider_name", base.as_ref().map(|o| o.provider_name.clone()).unwrap_or_else(|| "SSO".into())).chars().take(40).collect(),
        allowed_domains: list(&b, "allowed_domains").map(|v| v.into_iter().map(|d| d.trim_start_matches('@').to_string()).collect()).or_else(|| base.as_ref().map(|o| o.allowed_domains.clone())).unwrap_or_default(),
        admin_emails: list(&b, "admin_emails").or_else(|| base.as_ref().map(|o| o.admin_emails.clone())).unwrap_or_default(),
        auto_create: b.get("auto_create").and_then(Value::as_bool).unwrap_or(base.as_ref().map(|o| o.auto_create).unwrap_or(true)),
        link_by_email: b.get("link_by_email").and_then(Value::as_bool).unwrap_or(base.as_ref().map(|o| o.link_by_email).unwrap_or(false)),
    };
    if new.provider_name.is_empty() {
        return Err(ApiError::bad("provider_name 不能为空", ""));
    }
    if b.get("skip_check").and_then(Value::as_bool) != Some(true) {
        crate::auth::oidc_check(&new).await?;
    }
    let ver = st.keys.current();
    let s = StoredOidc {
        enabled: true,
        issuer: new.issuer.clone(),
        client_id: new.client_id.clone(),
        client_secret_enc: hex::encode(st.keys.encrypt(ver, new.client_secret.as_bytes(), "oidc_secret", "oidc")),
        key_version: ver,
        redirect_url: new.redirect_url.clone(),
        scopes: new.scopes.clone(),
        provider_name: new.provider_name.clone(),
        allowed_domains: new.allowed_domains.clone(),
        admin_emails: new.admin_emails.clone(),
        auto_create: new.auto_create,
        link_by_email: new.link_by_email,
    };
    let _ = old;
    st.db.exec("INSERT INTO settings (k, v) VALUES ('oidc', ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v", p![serde_json::to_string(&s).unwrap()]).await?;
    st.set_oidc(Some(new.clone()));
    crate::apps::audit(&st.db, &who.actor(), "oidc.update", &format!("issuer={} client_id={}", new.issuer, new.client_id)).await;
    Ok(Json(json!({"source": "console", "config": oidc_view(&new)})).into_response())
}

/// Drop the console override and go back to whatever the environment says.
pub async fn oidc_reset(State(st): State<St>, h: HeaderMap) -> R {
    let who = principal(&st, &h).await?;
    who.require_owner()?;
    st.db.exec("DELETE FROM settings WHERE k = 'oidc'", vec![]).await?;
    st.set_oidc(st.cfg.oidc.clone());
    if st.oidc().is_none() {
        let mut r = st.rt();
        if !r.local_login_enabled {
            r.local_login_enabled = true;
            st.db.exec("INSERT INTO settings (k, v) VALUES ('local_login_enabled', '1') ON CONFLICT (k) DO UPDATE SET v = excluded.v", vec![]).await?;
            st.set_rt(r);
        }
    }
    crate::apps::audit(&st.db, &who.actor(), "oidc.reset_to_env", "").await;
    Ok(Json(json!({"source": oidc_source(&st).await, "config": st.oidc().as_ref().map(oidc_view)})).into_response())
}
