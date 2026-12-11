//! WeCom scan login for the console. A self-built app (corpid + agentid + its secret) turns a one-time `code`
//! into the member's userid (auth/getuserinfo). The userid is bound to a console account through `identities`
//! (issuer `wecom:<corpid>`). Unknown members become `pending` accounts until a superadmin/owner approves them
//! (switchable). Logging in here does NOT give a WeCom admin-console session: that is a separate admin auth.

use crate::{
    auth::{self, principal},
    db::{self, now_ms},
    errors::ApiError,
    p, secure, St,
};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use wecom_client::ClientError;

type R<T = Response> = Result<T, ApiError>;

const LOGIN_BASE: &str = "https://login.work.weixin.qq.com/wwlogin/sso/login";

#[derive(Serialize, Deserialize, Clone)]
pub struct WeLogin {
    pub enabled: bool,
    pub corp_id: String,
    pub agent_id: i64,
    pub secret_enc: String,
    pub key_version: i64,
    pub redirect_url: String,
    pub require_approval: bool,
    pub notify: bool,
}

pub async fn load(st: &St) -> Option<WeLogin> {
    let r = st.db.one("SELECT v FROM settings WHERE k = 'wecom_login'", vec![]).await.ok()??;
    serde_json::from_str(&db::s(&r, "v")).ok()
}

fn secret_of(st: &St, c: &WeLogin) -> Option<String> {
    st.keys.decrypt_string(c.key_version, &hex::decode(&c.secret_enc).ok()?, "wecom_login_secret", "wecom_login").ok()
}

fn issuer(c: &WeLogin) -> String {
    format!("wecom:{}", c.corp_id)
}

/// What the login page may know: only whether the button exists.
pub async fn public_view(st: &St) -> Value {
    match load(st).await {
        Some(c) if c.enabled => json!({"name": "企业微信", "login_url": "/auth/wecom/login", "approval": c.require_approval}),
        _ => Value::Null,
    }
}

fn view(c: &WeLogin) -> Value {
    json!({"enabled": c.enabled, "corp_id": c.corp_id, "agent_id": c.agent_id, "secret_set": !c.secret_enc.is_empty(), "redirect_url": c.redirect_url,
        "require_approval": c.require_approval, "notify": c.notify})
}

fn default_redirect(st: &St) -> String {
    format!("{}/auth/wecom/callback", st.cfg.public_base.trim_end_matches('/'))
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

async fn token(st: &St, corp_id: &str, secret: &str) -> Result<(String, String), ClientError> {
    let key = format!("wecom-login|{}", secure::fingerprint(secret));
    let t = st.tokens.get(&st.client, &key, corp_id, secret).await?;
    Ok((key, t))
}

fn is_token_error(e: &ClientError) -> bool {
    matches!(e, ClientError::Wecom(w) if w.errcode == 40014 || w.errcode == 42001)
}

/// getuserinfo with one retry when the cached token was expired early.
async fn userinfo(st: &St, c: &WeLogin, secret: &str, code: &str) -> Result<Value, ClientError> {
    let (key, t) = token(st, &c.corp_id, secret).await?;
    match st.client.auth_getuserinfo(&t, code).await {
        Err(e) if is_token_error(&e) => {
            st.tokens.invalidate(&key, &t).await;
            let (_, t2) = token(st, &c.corp_id, secret).await?;
            st.client.auth_getuserinfo(&t2, code).await
        }
        r => r,
    }
}

// ---------------------------------------------------------------- browser flow

/// Start: set a signed state cookie and send the browser to WeCom's scan page. `?bind=1` binds the WeCom
/// identity to the account that is signed in now (so a superadmin can scan into their existing account).
pub async fn login(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let Some(c) = load(&st).await.filter(|c| c.enabled) else { return Ok(auth::fail_redirect(&st, "wecom_disabled")) };
    let bind = if q.get("bind").map(String::as_str) == Some("1") {
        match auth::session_user(&st, &h).await {
            Some(u) => u,
            None => return Ok(auth::fail_redirect(&st, "state_missing")),
        }
    } else {
        String::new()
    };
    let csrf = secure::random_hex(16);
    let payload = format!("{}\n{}\n{}", csrf, bind, now_ms() + 600_000);
    let url = format!("{LOGIN_BASE}?login_type=CorpApp&appid={}&agentid={}&redirect_uri={}&state={}", enc(&c.corp_id), c.agent_id, enc(&c.redirect_url), csrf);
    let cookie = format!("wg_wecom={}; HttpOnly; SameSite=Lax; Path=/auth/wecom; Max-Age=600{}", auth::sign(&st, &payload), auth::pub_secure_cookie(&st));
    Ok(auth::add_cookie(Redirect::to(&url).into_response(), &cookie))
}

fn clear_cookie(resp: Response) -> Response {
    auth::add_cookie(resp, "wg_wecom=; HttpOnly; SameSite=Lax; Path=/auth/wecom; Max-Age=0")
}

fn back(st: &St, query: &str) -> Response {
    clear_cookie(Redirect::to(&format!("{}/?{}", st.cfg.public_base.trim_end_matches('/'), query)).into_response())
}

pub async fn callback(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let Some(c) = load(&st).await.filter(|c| c.enabled) else { return Ok(back(&st, "login_error=wecom_disabled")) };
    let Some(payload) = auth::cookie_value(&h, "wg_wecom").and_then(|v| auth::open(&st, &v)) else { return Ok(back(&st, "login_error=state_missing")) };
    let parts: Vec<&str> = payload.split('\n').collect();
    let state = q.get("state").map(String::as_str).unwrap_or("");
    if parts.len() != 3 || parts[2].parse::<i64>().unwrap_or(0) < now_ms() || !secure::ct_eq(parts[0].as_bytes(), state.as_bytes()) {
        return Ok(back(&st, "login_error=state_mismatch"));
    }
    let bind = parts[1];
    let Some(code) = q.get("code").filter(|c| !c.is_empty()) else { return Ok(back(&st, "login_error=idp_denied")) };
    let Some(secret) = secret_of(&st, &c) else { return Ok(back(&st, "login_error=wecom_error")) };
    let info = match userinfo(&st, &c, &secret, code).await {
        Ok(v) => v,
        Err(ClientError::Wecom(w)) if w.errcode == 40029 || w.errcode == 40163 => return Ok(back(&st, "login_error=code_invalid")),
        Err(ClientError::Wecom(w)) if w.errcode == 50001 => return Ok(back(&st, "login_error=domain_mismatch")),
        Err(e) => {
            tracing::warn!("wecom login: getuserinfo failed: {e}");
            return Ok(back(&st, "login_error=wecom_error"));
        }
    };
    let Some(userid) = info.get("userid").and_then(Value::as_str).filter(|u| !u.is_empty()).map(String::from) else {
        return Ok(back(&st, "login_error=not_member"));
    };
    let iss = issuer(&c);
    let ident = st.db.one("SELECT user_id FROM identities WHERE issuer = ? AND sub = ?", p![&iss, &userid]).await?.map(|r| db::s(&r, "user_id"));

    if !bind.is_empty() {
        if auth::session_user(&st, &h).await.as_deref() != Some(bind) {
            return Ok(back(&st, "login_error=state_missing"));
        }
        match ident {
            Some(u) if u != bind => return Ok(back(&st, "login_error=wecom_taken")),
            Some(_) => {}
            None => {
                st.db.exec("INSERT INTO identities (issuer, sub, user_id, created_at) VALUES (?,?,?,?) ON CONFLICT DO NOTHING", p![&iss, &userid, bind, now_ms()]).await?;
                crate::apps::audit(&st.db, bind, "wecom.bind", &userid).await;
            }
        }
        return Ok(back(&st, "wecom_bound=1"));
    }

    let (uid, fresh) = match ident {
        Some(u) => (u, false),
        None => (create_member(&st, &c, &secret, &iss, &userid).await?, true),
    };
    if st.db.count("SELECT COUNT(*) FROM users WHERE id = ? AND disabled <> 0", p![&uid]).await? > 0 {
        return Ok(back(&st, "login_error=user_disabled"));
    }
    if let Some(r) = auth::approval_block(&st, &uid).await? {
        if fresh {
            let name = st.db.one("SELECT display_name FROM users WHERE id = ?", p![&uid]).await?.and_then(|r| db::os(&r, "display_name")).unwrap_or_else(|| userid.clone());
            let st2 = st.clone();
            tokio::spawn(async move { notify_pending(&st2, &name, &userid).await });
        }
        return Ok(clear_cookie(r));
    }
    let cookie = auth::new_session(&st, &uid).await?;
    Ok(clear_cookie(auth::add_cookie(Redirect::to(&format!("{}/", st.cfg.public_base.trim_end_matches('/'))).into_response(), &cookie)))
}

/// First scan from an unknown member: create the account (pending, or approved when approval is off).
async fn create_member(st: &St, c: &WeLogin, secret: &str, iss: &str, userid: &str) -> R<String> {
    let email = format!("{}@wecom.invalid", userid.to_lowercase());
    let name = display_name(st, c, secret, userid).await;
    let approval = if c.require_approval { "pending" } else { "approved" };
    let now = now_ms();
    let id = secure::new_id("usr");
    // '!' is not a valid argon2 hash: this account signs in through WeCom only.
    st.db.exec("INSERT INTO users (id, email, password_hash, role, approval, display_name, created_at) VALUES (?,?,?,?,?,?,?) ON CONFLICT DO NOTHING", p![&id, &email, "!", "member", approval, name, now]).await?;
    let uid = st.db.one("SELECT id FROM users WHERE email = ?", p![&email]).await?.map(|r| db::s(&r, "id")).ok_or_else(|| ApiError::internal(anyhow::anyhow!("user row missing")))?;
    st.db.exec("INSERT INTO identities (issuer, sub, user_id, created_at) VALUES (?,?,?,?) ON CONFLICT DO NOTHING", p![iss, userid, &uid, now]).await?;
    crate::apps::audit(&st.db, "wecom", if c.require_approval { "wecom.pending" } else { "wecom.autocreate" }, userid).await;
    Ok(uid)
}

/// Best effort: contact permissions often hide names from apps. Falls back to nothing (UI shows the userid).
async fn display_name(st: &St, c: &WeLogin, secret: &str, userid: &str) -> Option<String> {
    let (_, t) = token(st, &c.corp_id, secret).await.ok()?;
    let v = st.client.user_get(&t, userid).await.ok()?;
    v.get("name").and_then(Value::as_str).filter(|n| !n.is_empty() && *n != userid).map(|n| n.chars().take(40).collect())
}

// ---------------------------------------------------------------- notifications (via the login app)

async fn send_text(st: &St, to: &[String], text: &str) {
    let Some(c) = load(st).await.filter(|c| c.enabled) else { return };
    let Some(secret) = secret_of(st, &c) else { return };
    if to.is_empty() {
        return;
    }
    let payload = json!({"touser": to.join("|"), "msgtype": "text", "agentid": c.agent_id, "text": {"content": text}});
    let Ok((key, t)) = token(st, &c.corp_id, &secret).await else { return };
    if let Err(e) = st.client.message_send(&t, &payload).await {
        if is_token_error(&e) {
            st.tokens.invalidate(&key, &t).await;
        }
        tracing::warn!("wecom login notify failed: {e}");
    }
}

/// Tell every enabled superadmin that has a bound WeCom identity.
async fn notify_pending(st: &St, name: &str, userid: &str) {
    let Some(c) = load(st).await.filter(|c| c.enabled && c.notify) else { return };
    let rows = st
        .db
        .all("SELECT i.sub FROM identities i JOIN users u ON u.id = i.user_id WHERE i.issuer = ? AND u.role = 'superadmin' AND u.disabled = 0 AND u.approval = 'approved'", p![issuer(&c)])
        .await
        .unwrap_or_default();
    let to: Vec<String> = rows.iter().map(|r| db::s(r, "sub")).collect();
    let who = if name == userid { userid.to_string() } else { format!("{name}（{userid}）") };
    send_text(st, &to, &format!("【WeCom Gateway】{who} 申请登录控制台，等待审批。\n打开 {}/#/users 批准或拒绝。", st.cfg.public_base.trim_end_matches('/'))).await;
}

/// Best-effort alert that an app hit errcode 60020 (egress IP not in its trusted list).
/// The login app's own sends need a trusted IP too, so this can fail when it matters most — warn only.
pub async fn notify_ip_untrusted(st: &St) {
    let Some(c) = load(st).await.filter(|c| c.enabled && c.notify) else { return };
    let rows = st
        .db
        .all("SELECT i.sub FROM identities i JOIN users u ON u.id = i.user_id WHERE i.issuer = ? AND u.role = 'superadmin' AND u.disabled = 0 AND u.approval = 'approved'", p![issuer(&c)])
        .await
        .unwrap_or_default();
    let to: Vec<String> = rows.iter().map(|r| db::s(r, "sub")).collect();
    send_text(st, &to, &format!("【WeCom Gateway】一个应用的企业微信出口 IP 不在可信列表里（60020），消息发不出去。\n打开 {}/#/settings 看当前出口 IP，把它加进企业微信后台对应应用的「企业可信 IP」。", st.cfg.public_base.trim_end_matches('/'))).await;
}

/// Tell the member the outcome (only when they have a WeCom identity, i.e. came in through scan login).
pub async fn notify_decision(st: &St, uid: &str, approved: bool) {
    let Some(c) = load(st).await.filter(|c| c.enabled && c.notify) else { return };
    let Ok(Some(r)) = st.db.one("SELECT sub FROM identities WHERE issuer = ? AND user_id = ?", p![issuer(&c), uid]).await else { return };
    let text = if approved { format!("【WeCom Gateway】你的登录申请已通过，现在可以扫码登录：{}", st.cfg.public_base.trim_end_matches('/')) } else { "【WeCom Gateway】你的登录申请未通过。".to_string() };
    send_text(st, &[db::s(&r, "sub")], &text).await;
}

// ---------------------------------------------------------------- admin API (superadmin)

pub async fn get_cfg(State(st): State<St>, h: HeaderMap) -> R {
    principal(&st, &h).await?.require_superadmin()?;
    let c = load(&st).await;
    Ok(Json(json!({"config": c.as_ref().map(view), "default_redirect_url": default_redirect(&st), "bindings": bindings(&st, c.as_ref()).await?})).into_response())
}

async fn bindings(st: &St, c: Option<&WeLogin>) -> R<i64> {
    let Some(c) = c else { return Ok(0) };
    Ok(st.db.count("SELECT COUNT(*) FROM identities WHERE issuer = ?", p![issuer(c)]).await?)
}

pub async fn put_cfg(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let who = principal(&st, &h).await?;
    who.require_superadmin()?;
    let b: Value = serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let old = load(&st).await;
    let s = |k: &str, d: String| b.get(k).and_then(Value::as_str).map(|v| v.trim().to_string()).unwrap_or(d);
    let flag = |k: &str, d: bool| b.get(k).and_then(Value::as_bool).unwrap_or(d);
    let corp_id = s("corp_id", old.as_ref().map(|o| o.corp_id.clone()).unwrap_or_default());
    let agent_id = match b.get("agent_id") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(v)) => v.trim().parse().unwrap_or(0),
        _ => old.as_ref().map(|o| o.agent_id).unwrap_or(0),
    };
    let redirect = {
        let r = s("redirect_url", old.as_ref().map(|o| o.redirect_url.clone()).unwrap_or_default());
        if r.is_empty() {
            default_redirect(&st)
        } else {
            r
        }
    };
    let enabled = flag("enabled", true);
    let secret = match b.get("secret").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        Some(v) => v.to_string(),
        None => old.as_ref().and_then(|o| secret_of(&st, o)).unwrap_or_default(),
    };
    if enabled {
        if corp_id.is_empty() || agent_id <= 0 || secret.is_empty() {
            return Err(ApiError::bad("corp_id、agent_id、secret 都要填", "在企业微信管理后台「应用管理 → 自建应用」里查看"));
        }
        crate::settings::http_ok(&redirect, "redirect_url")?;
        // The secret must be able to get a token and the agent must exist, before anything is stored.
        let (key, t) = token(&st, &corp_id, &secret).await.map_err(|e| ApiError::new(400, "WECOM_CHECK_FAILED", format!("用这个 corpid/secret 换 access_token 失败: {e}"), "核对 corpid 和该自建应用的 secret；应用必须是启用状态，部分企业还要把网关出口 IP 加到应用的可信 IP"))?;
        if let Err(e) = st.client.agent_get(&t, agent_id).await {
            st.tokens.invalidate(&key, &t).await;
            return Err(ApiError::new(400, "WECOM_CHECK_FAILED", format!("agentid 校验失败: {e}"), "核对 agentid 是否属于这个 secret 对应的应用"));
        }
    }
    let ver = st.keys.current();
    let new = WeLogin {
        enabled,
        corp_id,
        agent_id,
        secret_enc: if secret.is_empty() { String::new() } else { hex::encode(st.keys.encrypt(ver, secret.as_bytes(), "wecom_login_secret", "wecom_login")) },
        key_version: ver,
        redirect_url: redirect,
        require_approval: flag("require_approval", old.as_ref().map(|o| o.require_approval).unwrap_or(true)),
        notify: flag("notify", old.as_ref().map(|o| o.notify).unwrap_or(true)),
    };
    st.db.exec("INSERT INTO settings (k, v) VALUES ('wecom_login', ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v", p![serde_json::to_string(&new).unwrap()]).await?;
    crate::apps::audit(&st.db, &who.actor(), if enabled { "wecom_login.update" } else { "wecom_login.disable" }, &format!("corp={} agent={} approval={}", new.corp_id, new.agent_id, new.require_approval)).await;
    Ok(Json(json!({"config": view(&new), "default_redirect_url": default_redirect(&st)})).into_response())
}

/// Forget the login app entirely (existing bindings stay in the table but stop working).
pub async fn delete_cfg(State(st): State<St>, h: HeaderMap) -> R {
    let who = principal(&st, &h).await?;
    who.require_superadmin()?;
    st.db.exec("DELETE FROM settings WHERE k = 'wecom_login'", vec![]).await?;
    crate::apps::audit(&st.db, &who.actor(), "wecom_login.delete", "").await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// POST /admin/v1/wecom-login/as-app (superadmin): register the login's self-built app as a gateway app of kind
/// GET /admin/v1/wecom-login/binding: the WeCom identities bound to the signed-in console user.
pub async fn my_binding(State(st): State<St>, h: HeaderMap) -> R {
    let who = principal(&st, &h).await?;
    let Some(uid) = who.user_id else { return Ok(Json(json!({"bound": []})).into_response()) };
    let rows = st.db.all("SELECT sub, created_at FROM identities WHERE user_id = ? AND issuer LIKE 'wecom:%'", p![&uid]).await?;
    let l: Vec<Value> = rows.iter().map(|r| json!({"userid": db::s(r, "sub"), "bound_at": db::i(r, "created_at")})).collect();
    Ok(Json(json!({"bound": l})).into_response())
}

/// DELETE /admin/v1/wecom-login/binding: unbind this user's WeCom identities. They can still sign in by password
/// or SSO; a later scan of the same WeCom account becomes a new pending member again unless they bind once more.
/// Refused when the account has no password and no SSO identity, since it would lock the user out.
pub async fn my_unbind(State(st): State<St>, h: HeaderMap) -> R {
    let who = principal(&st, &h).await?;
    let uid = who.user_id.clone().ok_or_else(|| ApiError::bad("admin token 没有绑定关系", ""))?;
    let has_pw = st.db.count("SELECT COUNT(*) FROM users WHERE id = ? AND password_hash <> '!'", p![&uid]).await? > 0;
    let other = st.db.count("SELECT COUNT(*) FROM identities WHERE user_id = ? AND issuer NOT LIKE 'wecom:%'", p![&uid]).await? > 0;
    if !has_pw && !other {
        return Err(ApiError::new(409, "WOULD_LOCK_OUT", "解绑后这个账号就没有任何登录方式了", "先设置密码或绑定 SSO"));
    }
    st.db.exec("DELETE FROM identities WHERE user_id = ? AND issuer LIKE 'wecom:%'", p![&uid]).await?;
    crate::apps::audit(&st.db, &uid, "wecom.unbind", &uid).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `app`, reusing the stored secret server-side, so sending, recall and the WeCom-side tools can use it. The
/// login settings are not touched.
pub async fn as_app(State(st): State<St>, h: HeaderMap) -> R {
    let who = principal(&st, &h).await?;
    who.require_superadmin()?;
    let c = load(&st).await.ok_or_else(|| ApiError::bad("还没有配置企业微信登录", ""))?;
    let secret = secret_of(&st, &c).ok_or_else(|| ApiError::bad("登录配置里的 secret 解不开", "在登录设置里重新填一次 secret"))?;
    let v = crate::apps::verify(&st.client, &c.corp_id, c.agent_id, &secret).await?;
    let id = secure::new_id("app");
    let ver = st.keys.current();
    let n = st
        .db
        .exec(
            "INSERT INTO apps (id, name, corp_id, agent_id, secret_enc, key_version, app_name, allow_users, allow_parties, allow_tags, status, enabled, last_verified_at, created_at, owner_id) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![
                id.clone(), format!("{}（登录用应用）", v.app_name), c.corp_id.clone(), c.agent_id,
                st.keys.encrypt(ver, secret.as_bytes(), "secret", &id), ver, v.app_name.clone(),
                serde_json::to_string(&v.users).unwrap(), serde_json::to_string(&v.parties).unwrap(), serde_json::to_string(&v.tags).unwrap(),
                "active", 1i64, now_ms(), now_ms(), crate::auth::default_owner(&st, &who).await
            ],
        )
        .await?;
    if n == 0 {
        return Err(ApiError::new(409, "APP_EXISTS", "这个 corp_id + agent_id 已经添加过了", ""));
    }
    crate::apps::audit(&st.db, &who.actor(), "app.create", &id).await;
    Ok(Json(json!({"id": id, "name": v.app_name, "agent_id": c.agent_id})).into_response())
}
