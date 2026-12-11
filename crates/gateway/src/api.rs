use crate::{
    apps::{self, AppRow},
    db::{self, now_ms},
    errors::ApiError,
    inbox, media,
    outbox::{self, SendReq},
    p, secure, St,
};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, patch},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::atomic::Ordering};

type R<T = Response> = Result<T, ApiError>;

pub fn router(st: St) -> Router {
    // Callback routes get a small body limit: WeCom payloads are a few KB, media never travels inline.
    let cb = Router::new()
        .route("/cb/:app_id", get(cb_verify).post(cb_receive))
        .route("/cb/aibot/:app_id", get(aibot_cb_verify).post(aibot_cb_receive))
        .layer(DefaultBodyLimit::max(1024 * 1024));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/", get(crate::console::index))
        .route("/console/*path", get(crate::console::asset))
        .route("/readyz", get(readyz))
        .route("/openapi.json", get(|| async { axum::Json(crate::openapi::spec()) }))
        .route("/metrics", get(metrics))
        // callbacks (public, signature-protected, body-limited via `cb`)
        .merge(cb)
        // caller API (Bearer wk_live_...)
        .route("/send", get(send_min).post(send_min))
        .route("/hook/:source", post(hook_in))
        // Server酱 / Bark compatible entry points (the key goes where the SendKey / device key goes)
        .route("/sct/:k", get(sct_send).post(sct_send))
        .route("/bark/push", post(bark_push))
        .route("/bark/:k", get(bark_send).post(bark_send))
        .route("/bark/:k/:a", get(bark_send).post(bark_send))
        .route("/bark/:k/:a/:b", get(bark_send).post(bark_send))
        .route("/bark/:k/:a/:b/:c", get(bark_send).post(bark_send))
        .route("/v1/messages", post(send).get(list_messages))
        .route("/v1/messages/:id", get(get_message))
        .route("/v1/messages/:id/retry", post(retry_message))
        .route("/v1/messages/:id/recall", post(recall_message))
        .route("/v1/cards/update", post(card_update))
        .route("/v1/kf/send", post(kf_send_caller))
        .route("/v1/media", post(upload_media))
        .route("/v1/media/:id", get(download_media))
        .route("/v1/aibot/streams", post(aibot_stream_create))
        .route("/v1/aibot/streams/:id", patch(aibot_stream_patch))
        .route("/v1/aibot/cards/update", post(aibot_card_update))
        .route("/v1/events", get(list_events))
        .route("/v1/events/:id/replay", post(replay_event))
        // console auth
        .route("/auth/config", get(crate::auth::config))
        .route("/auth/register", post(crate::auth::register))
        .route("/auth/login", post(crate::auth::login))
        .route("/auth/logout", post(crate::auth::logout))
        .route("/auth/me", get(crate::auth::me))
        .route("/auth/oidc/login", get(crate::auth::oidc_login))
        .route("/auth/oidc/callback", get(crate::auth::oidc_callback))
        .route("/auth/wecom/login", get(crate::wecom_login::login))
        .route("/auth/wecom/callback", get(crate::wecom_login::callback))
        .route("/admin/v1/wecom-login/as-app", post(crate::wecom_login::as_app))
        .route("/admin/v1/wecom-login/binding", get(crate::wecom_login::my_binding).delete(crate::wecom_login::my_unbind))
        .route("/admin/v1/wecom-login", get(crate::wecom_login::get_cfg).put(crate::wecom_login::put_cfg).delete(crate::wecom_login::delete_cfg))
        .route("/admin/v1/users/:id/approve", post(crate::settings::user_approve))
        .route("/admin/v1/users/:id/reject", post(crate::settings::user_reject))
        // admin API (admin token or console session)
        .route("/admin/v1/diagnose", get(diagnose))
        .route("/admin/v1/selfalert", get(selfalert_get).put(selfalert_put))
        .route("/admin/v1/apps", post(app_create).get(app_list))
        .route("/admin/v1/apps/:id", get(app_get).patch(app_patch).delete(app_delete))
        .route("/admin/v1/apps/:id/config", get(appcfg_get).put(appcfg_put))
        .route("/admin/v1/apps/:id/verify", post(app_verify))
        .route("/admin/v1/apps/:id/wecom-agent", get(app_wecom_agent))
        .route("/admin/v1/apps/:id/wecom-set", post(app_wecom_set))
        .route("/admin/v1/apps/:id/wecom-ips", get(app_wecom_ips))
        .route("/admin/v1/apps/:id/users", get(app_users))
        .route("/admin/v1/apps/:id/menu", get(app_menu_get).put(app_menu_put).delete(app_menu_delete))
        .route("/admin/v1/apps/:id/kf", get(kf_status))
        .route("/admin/v1/apps/:id/kf/accounts", get(kf_accounts_list).post(kf_accounts_add))
        .route("/admin/v1/apps/:id/kf/accounts/:kfid", patch(kf_accounts_patch).delete(kf_accounts_del))
        .route("/admin/v1/apps/:id/kf/accounts/:kfid/contact-way", post(kf_contact_way))
        .route("/admin/v1/apps/:id/kf/send", post(kf_send_admin))
        .route("/admin/v1/apps/:id/kf/welcome", axum::routing::put(kf_welcome))
        .route("/admin/v1/apps/:id/kf/pull", post(kf_pull_now))
        .route("/admin/v1/apps/:id/aibot/reconnect", post(aibot_reconnect))
        .route("/admin/v1/apps/:id/aibot/selftest", post(aibot_selftest))
        .route("/admin/v1/apps/:id/chats", get(aibot_chats))
        .route("/admin/v1/apps/:id/keys", post(key_create).get(key_list))
        .route("/admin/v1/apps/:id/send", post(admin_send))
        .route("/admin/v1/apps/:id/media", post(admin_media))
        .route("/admin/v1/keys/:id", delete(key_revoke))
        .route("/admin/v1/messages", get(admin_messages))
        .route("/admin/v1/messages/:id", get(admin_message))
        .route("/admin/v1/messages/:id/retry", post(admin_retry))
        .route("/admin/v1/setup/guide", get(crate::setup_guide::get))
        .route("/admin/v1/settings", get(crate::settings::get).put(crate::settings::put))
        .route("/admin/v1/oidc", get(crate::settings::oidc_get).put(crate::settings::oidc_put).delete(crate::settings::oidc_reset))
        .route("/admin/v1/system", get(crate::settings::system))
        .route("/admin/v1/users", get(crate::settings::users))
        .route("/admin/v1/users/:id", patch(crate::settings::user_patch).delete(crate::settings::user_delete))
        .route("/admin/v1/audit", get(crate::settings::audit))
        .route("/admin/v1/events", get(admin_events))
        .route("/admin/v1/events/:id/replay", post(admin_replay))
        .fallback(ww_verify_fallback)
        .layer(DefaultBodyLimit::max(25 * 1024 * 1024))
        .with_state(st)
}

// ---------------------------------------------------------------- auth

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

async fn admin(st: &St, h: &HeaderMap) -> R<crate::auth::Principal> {
    crate::auth::principal(st, h).await
}

struct KeyCtx {
    key_id: String,
    rate: i64,
    app: AppRow,
}

async fn auth_key(st: &St, h: &HeaderMap) -> R<KeyCtx> {
    let tok = bearer(h).ok_or_else(ApiError::unauthorized)?;
    auth_token(st, tok, h).await
}

/// Caller IP as the reverse proxy saw it: the last X-Forwarded-For entry (the one our own proxy appended).
fn caller_ip(h: &HeaderMap) -> Option<std::net::IpAddr> {
    h.get("x-forwarded-for")?.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
}

/// `allowed` is a comma/space separated list of IPs or CIDRs (v4 or v6). Empty list = no restriction.
pub fn ip_allowed(allowed: &str, ip: Option<std::net::IpAddr>) -> bool {
    let items: Vec<&str> = allowed.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).collect();
    if items.is_empty() {
        return true;
    }
    let Some(ip) = ip else { return false };
    items.iter().any(|it| cidr_has(it, ip))
}

fn cidr_has(item: &str, ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    let (net, bits) = match item.split_once('/') {
        Some((n, b)) => (n, b.parse::<u32>().ok()),
        None => (item, None),
    };
    let Ok(net) = net.parse::<IpAddr>() else { return false };
    match (net, ip) {
        (IpAddr::V4(n), IpAddr::V4(i)) => {
            let b = bits.unwrap_or(32).min(32);
            let mask = if b == 0 { 0 } else { u32::MAX << (32 - b) };
            u32::from(n) & mask == u32::from(i) & mask
        }
        (IpAddr::V6(n), IpAddr::V6(i)) => {
            let b = bits.unwrap_or(128).min(128);
            let mask = if b == 0 { 0 } else { u128::MAX << (128 - b) };
            u128::from(n) & mask == u128::from(i) & mask
        }
        _ => false,
    }
}

/// Validates an allowlist entry list when it is saved.
fn check_allowed_ips(s: &str) -> R<String> {
    let items: Vec<&str> = s.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).collect();
    for it in &items {
        let ok = match it.split_once('/') {
            Some((n, b)) => n.parse::<std::net::IpAddr>().is_ok() && b.parse::<u32>().is_ok(),
            None => it.parse::<std::net::IpAddr>().is_ok(),
        };
        if !ok {
            return Err(ApiError::bad(format!("来源 IP 格式不对: {it}"), "写单个 IP 或 CIDR，多个用逗号分隔，例如 203.0.113.5,10.0.0.0/8"));
        }
    }
    Ok(items.join(","))
}

/// Keep only the first and last 4 characters of a key for logs; short values are fully hidden.
pub fn mask_key(k: &str) -> String {
    let c: Vec<char> = k.chars().collect();
    if c.len() <= 12 {
        return "****".to_string();
    }
    format!("{}…{}", c[..4].iter().collect::<String>(), c[c.len() - 4..].iter().collect::<String>())
}

async fn auth_token(st: &St, tok: &str, h: &HeaderMap) -> R<KeyCtx> {
    let row = st.db.one("SELECT * FROM api_keys WHERE key_hash = ?", p![secure::sha256(tok.as_bytes())]).await?.ok_or_else(ApiError::unauthorized)?;
    if db::oi(&row, "revoked_at").is_some() {
        return Err(ApiError::new(401, "KEY_REVOKED", "这把 Key 已被撤销", "创建新的 Key"));
    }
    if db::oi(&row, "expires_at").map(|e| e < now_ms()).unwrap_or(false) {
        return Err(ApiError::new(401, "KEY_EXPIRED", "这把 Key 已过期", "创建新的 Key"));
    }
    if let Some(list) = db::os(&row, "allowed_ips").filter(|s| !s.is_empty()) {
        if !ip_allowed(&list, caller_ip(h)) {
            tracing::warn!(key = %db::s(&row, "prefix"), "api key used from an IP outside its allowlist");
            return Err(ApiError::new(403, "IP_NOT_ALLOWED", "这把 Key 不允许从当前来源 IP 使用", "在应用的 Key 里把调用方 IP 加进来源白名单，或去掉白名单"));
        }
    }
    let app = apps::load(&st.db, &db::s(&row, "app_id")).await.map_err(|_| ApiError::unauthorized())?;
    if !app.enabled {
        return Err(ApiError::new(403, "APP_DISABLED", "应用已停用", "在管理端启用应用"));
    }
    let kid = db::s(&row, "id");
    let _ = st.db.exec("UPDATE api_keys SET last_used_at = ? WHERE id = ?", p![now_ms(), &kid]).await;
    Ok(KeyCtx { key_id: kid, rate: db::i(&row, "rate_limit_per_min"), app })
}

fn parse<T: for<'de> Deserialize<'de>>(body: &[u8]) -> R<T> {
    serde_json::from_slice(body).map_err(|e| ApiError::bad(format!("请求体不是合法 JSON 或字段不对: {e}"), "检查字段名和类型，见 DESIGN.md"))
}

fn json_resp(status: u16, v: Value) -> Response {
    (StatusCode::from_u16(status).unwrap(), Json(v)).into_response()
}

// ---------------------------------------------------------------- health

/// WeCom trusted-domain ownership check: serves data/wwverify/WW_verify_<token>.txt
/// (drop the downloaded file there; nothing is hardcoded). Public but read-only and
/// strictly name-filtered, so it cannot leak anything else.
async fn ww_verify_fallback(State(st): State<St>, uri: axum::http::Uri) -> R<Response> {
    let name = uri.path().trim_start_matches('/');
    if !name.starts_with("WW_verify_") || !name.ends_with(".txt") || name.len() > 64 || name.contains('/')
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(ApiError::new(404, "NOT_FOUND", "not found", ""));
    }
    let dir = st.cfg.media_dir.parent().map(|d| d.join("wwverify")).unwrap_or_else(|| "data/wwverify".into());
    let body = tokio::fs::read(dir.join(name)).await.map_err(|_| ApiError::new(404, "NOT_FOUND", "not found", ""))?;
    Ok(([(header::CONTENT_TYPE, "text/plain"), (header::CACHE_CONTROL, "no-cache")], body).into_response())
}

async fn readyz(State(st): State<St>) -> R<Response> {
    st.db.count("SELECT COUNT(*) FROM apps", vec![]).await?;
    let queued = st.db.count("SELECT COUNT(*) FROM outbox WHERE state = 'queued'", vec![]).await?;
    Ok(json_resp(200, json!({"ok": true, "queued": queued})))
}

async fn metrics(State(st): State<St>) -> R<Response> {
    let m = &st.metrics;
    let g = |k: &str, v: i64| format!("# TYPE {k} gauge\n{k} {v}\n");
    let c = |k: &str, v: u64| format!("# TYPE {k} counter\n{k} {v}\n");
    let mut out = String::new();
    out += &c("wecom_gateway_enqueued_total", m.enqueued.load(Ordering::Relaxed));
    out += &c("wecom_gateway_sent_total", m.sent.load(Ordering::Relaxed));
    out += &c("wecom_gateway_failed_total", m.failed.load(Ordering::Relaxed));
    out += &c("wecom_gateway_retried_total", m.retried.load(Ordering::Relaxed));
    out += &c("wecom_gateway_inbound_total", m.inbound.load(Ordering::Relaxed));
    out += &c("wecom_gateway_hook_delivered_total", m.hook_delivered.load(Ordering::Relaxed));
    out += &c("wecom_gateway_hook_dead_total", m.hook_dead.load(Ordering::Relaxed));
    out += &g("wecom_gateway_outbox_queued", st.db.count("SELECT COUNT(*) FROM outbox WHERE state = 'queued'", vec![]).await?);
    out += &g("wecom_gateway_outbox_dead", st.db.count("SELECT COUNT(*) FROM outbox WHERE state = 'dead'", vec![]).await?);
    out += &g("wecom_gateway_inbox_pending", st.db.count("SELECT COUNT(*) FROM inbox WHERE state = 'pending'", vec![]).await?);
    out += &g("wecom_gateway_inbox_dead", st.db.count("SELECT COUNT(*) FROM inbox WHERE state = 'dead'", vec![]).await?);
    Ok(([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], out).into_response())
}

// ---------------------------------------------------------------- callbacks

fn cb_query(q: &HashMap<String, String>) -> inbox::CbQuery {
    let g = |k: &str| q.get(k).cloned().unwrap_or_default();
    inbox::CbQuery { msg_signature: g("msg_signature"), timestamp: g("timestamp"), nonce: g("nonce"), echostr: q.get("echostr").cloned() }
}

async fn cb_verify(State(st): State<St>, Path(app_id): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> R<Response> {
    check_cb_source(&st, &app_id, &h);
    let echo = inbox::verify_url(&st, &app_id, &cb_query(&q)).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], echo).into_response())
}

async fn cb_receive(State(st): State<St>, Path(app_id): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: String) -> R<Response> {
    check_cb_source(&st, &app_id, &h);
    inbox::receive(&st, &app_id, &cb_query(&q), &body).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "success").into_response())
}

/// Advisory source check: warn when a callback comes from an IP outside WeCom's published
/// callback egress list. Never blocks — behind a proxy we only see X-Forwarded-For, and the
/// list refresh itself needs a working app token.
fn check_cb_source(st: &St, app_id: &str, h: &HeaderMap) {
    let Some(src) = h
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let cached = st.cb_ips.lock().unwrap().get(app_id).cloned();
    match cached {
        Some((ips, at)) if at.elapsed() < std::time::Duration::from_secs(3600) => {
            if !ips.iter().any(|i| i == src) {
                tracing::warn!(app_id = %app_id, src = %src, "callback source IP not in WeCom callback list");
            }
        }
        _ => {
            let (st2, aid) = (st.clone(), app_id.to_string());
            tokio::spawn(async move {
                if let Ok(app) = apps::load(&st2.db, &aid).await {
                    if let Ok(tok) = apps::token(&st2, &app).await {
                        if let Ok(v) = st2.client.get_callback_ip(&tok).await {
                            let ips: Vec<String> = v.get("ip_list").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                            st2.cb_ips.lock().unwrap().insert(aid, (ips, std::time::Instant::now()));
                        }
                    }
                }
            });
        }
    }
}

// ---------------------------------------------------------------- caller API

async fn do_send(st: &St, app: &AppRow, key_id: Option<&str>, rate: Option<i64>, h: &HeaderMap, q: &HashMap<String, String>, body: &[u8]) -> R {
    let req: SendReq = parse(body)?;
    let idem = h.get("idempotency-key").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if idem.as_ref().map(|s| s.len() > 128).unwrap_or(false) {
        return Err(ApiError::bad("Idempotency-Key 最长 128 字符", ""));
    }
    let mut req = req;
    let truthy = |k: &str| q.get(k).map(|v| matches!(v.as_str(), "1" | "true" | "yes")).unwrap_or(false);
    if truthy("split") {
        req.split = Some(true);
    }
    if truthy("markdown_to_text") {
        req.markdown_to_text = Some(true);
    }
    let mut req = req;
    crate::appcfg::apply(st, app, &mut req).await?;
    let mut parts = outbox::prepare(app, req);
    let multi = parts.len() > 1;
    let mut part_ids: Vec<String> = vec![];
    let (mut id, mut created) = (String::new(), true);
    for (i, r) in std::mem::take(&mut parts).into_iter().enumerate() {
        let k = if multi { idem.as_ref().map(|s| format!("{}-p{}", &s[..s.len().min(120)], i + 1)) } else { idem.clone() };
        let (pid, c) = outbox::enqueue(st, app, key_id, rate, k, r).await?;
        if i == 0 {
            id = pid.clone();
            created = c;
        }
        part_ids.push(pid);
    }
    if let Some(w) = q.get("wait").and_then(|v| v.parse::<u64>().ok()) {
        outbox::wait_terminal(st, &id, w.min(st.cfg.sync_wait_max_secs)).await?;
    }
    let row = st.db.one("SELECT * FROM outbox WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("消息"))?;
    let mut view = outbox::view(st, &row, false).await?;
    if multi {
        if let Some(o) = view.as_object_mut() {
            o.insert("parts".into(), json!(part_ids));
        }
    }
    let mut resp = json_resp(if created { 202 } else { 200 }, view);
    if !created {
        resp.headers_mut().insert("idempotent-replayed", "true".parse().unwrap());
    }
    Ok(resp)
}

async fn send(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>, body: axum::body::Bytes) -> R {
    let k = auth_key(&st, &h).await?;
    do_send(&st, &k.app, Some(&k.key_id), Some(k.rate), &h, &q, &body).await
}

/// GET|POST /send?key=...&to=a,b&text=...: the minimal send URL for tools that can only call a URL.
/// The key may sit in the query (`key`) or in a Bearer header. Only a masked key ever reaches the logs.
/// Body (POST): JSON in the SendReq shape, a form, or plain text used as the content.
async fn send_min(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>, body: axum::body::Bytes) -> R {
    let tok = match bearer(&h) {
        Some(t) => t.to_string(),
        None => q.get("key").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).ok_or_else(ApiError::unauthorized)?,
    };
    let k = auth_token(&st, &tok, &h).await?;
    let mut f: HashMap<String, String> = q.clone();
    f.remove("key");
    let mut req: SendReq = SendReq::default();
    let mut raw_json = false;
    let txt = String::from_utf8_lossy(&body).to_string();
    if txt.trim_start().starts_with('{') {
        req = parse(&body)?;
        raw_json = true;
    } else if !txt.trim().is_empty() {
        let is_form = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|v| v.starts_with("application/x-www-form-urlencoded")).unwrap_or(false);
        if is_form {
            for (a, b) in url::form_urlencoded::parse(&body) {
                if a != "key" {
                    f.insert(a.to_string(), b.to_string());
                }
            }
        } else {
            f.entry("text".into()).or_insert(txt.clone());
        }
    }
    let list = |v: &str| v.split([',', '|']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
    if let Some(v) = f.get("to") {
        req.to = list(v);
    }
    if let Some(v) = f.get("to_party") {
        req.to_party = list(v);
    }
    if let Some(v) = f.get("to_tag") {
        req.to_tag = list(v);
    }
    if let Some(v) = f.get("text").or_else(|| f.get("content")).or_else(|| f.get("msg")) {
        req.content = Some(v.clone());
    }
    for (name, slot) in [("title", &mut req.title), ("description", &mut req.description), ("url", &mut req.url), ("btntxt", &mut req.btntxt), ("chat_id", &mut req.chat_id), ("chat_type", &mut req.chat_type), ("reply_to", &mut req.reply_to)] {
        if let Some(v) = f.get(name) {
            *slot = Some(v.clone());
        }
    }
    if let Some(v) = f.get("template") {
        req.template = Some(v.clone());
    }
    if let Some(v) = f.get("group") {
        req.group = Some(v.clone());
    }
    if let Some(v) = f.get("urgent") {
        req.urgent = Some(matches!(v.as_str(), "1" | "true" | "yes"));
    }
    let qv: serde_json::Map<String, Value> = f.iter().filter_map(|(a, b)| a.strip_prefix("var_").map(|n| (n.to_string(), json!(b)))).collect();
    if !qv.is_empty() {
        req.vars = Some(Value::Object(qv));
    }
    if let Some(v) = f.get("type") {
        req.r#type = v.clone();
    } else if !raw_json {
        req.r#type = if k.app.is_aibot() { "markdown".into() } else { "text".into() };
    }
    if req.content.as_deref().map(str::is_empty).unwrap_or(true) && req.media_id.is_none() && req.data.is_none() && req.title.is_none() && req.template.is_none() {
        return Err(ApiError::bad("缺少消息内容：用 text=... 参数，或 POST 一段文字 / JSON", "例：/send?key=<Key>&to=UserID&text=hello"));
    }
    tracing::info!(app_id = %k.app.id, key = %mask_key(&tok), "minimal send");
    let sendq: HashMap<String, String> = q.iter().filter(|(a, _)| matches!(a.as_str(), "wait" | "split" | "markdown_to_text")).map(|(a, b)| (a.clone(), b.clone())).collect();
    let body = serde_json::to_vec(&req).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    do_send(&st, &k.app, Some(&k.key_id), Some(k.rate), &h, &sendq, &body).await
}

/// POST /hook/{alertmanager|grafana|uptimekuma|emby|generic}?key=&to=: take a monitoring tool's own webhook JSON,
/// render one readable message and send it through the same path as /send (same key, same limits).
async fn hook_in(State(st): State<St>, Path(source): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let v: Value = serde_json::from_slice(&body).map_err(|_| ApiError::bad("请求体不是 JSON", "把来源工具的 Webhook 地址指到这里，格式用它自带的 JSON"))?;
    let text = crate::hooks::render(&source, &v).map_err(|m| ApiError::bad(m, ""))?;
    let mut q2 = q.clone();
    // Identical alerts inside the window (default 5 minutes, dedup=0 turns it off) collapse into one message.
    let mins = q.get("dedup").and_then(|v| v.parse::<u64>().ok()).unwrap_or(5);
    let mut text = text;
    if mins > 0 {
        let tok = bearer(&h).map(String::from).or_else(|| q.get("key").cloned()).unwrap_or_default();
        auth_token(&st, &tok, &h).await?; // never answer "deduplicated" to a caller that is not allowed in
        let key = format!("{}|{}|{}", crate::secure::sha256_hex(tok.as_bytes()), q.get("to").cloned().unwrap_or_default(), text);
        match crate::hooks::dedup(&key, std::time::Duration::from_secs(mins * 60), std::time::Instant::now()) {
            crate::hooks::Dedup::Skip(n) => return Ok(json_resp(200, json!({"state": "deduplicated", "suppressed": n, "window_minutes": mins}))),
            crate::hooks::Dedup::Send(n) if n > 0 => text = format!("{text}\n（此前 {n} 条相同告警已合并）"),
            _ => {}
        }
    }
    q2.insert("text".into(), text);
    send_min(State(st), h, Query(q2), axum::body::Bytes::new()).await
}

async fn appcfg_get(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    Ok(Json(crate::appcfg::load(&st, &id).await).into_response())
}

async fn appcfg_put(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    let b: Value = parse(&body)?;
    let mut cur = crate::appcfg::load(&st, &id).await;
    let new = crate::appcfg::validate(&b)?;
    for (k, v) in new.as_object().unwrap() {
        cur[k] = v.clone();
    }
    if let Some(o) = cur.as_object_mut() {
        for k in ["quiet"] {
            if b.get(k).map(Value::is_null).unwrap_or(false) {
                o.remove(k);
            }
        }
    }
    crate::appcfg::save(&st, &id, &cur).await.map_err(ApiError::internal)?;
    apps::audit(&st.db, &who.actor(), "app.config.save", &id).await;
    Ok(Json(cur).into_response())
}

async fn selfalert_get(State(st): State<St>, h: HeaderMap) -> R {
    admin(&st, &h).await?.require_superadmin()?;
    let v = crate::watchdog::load_cfg(&st).await.unwrap_or(json!({"enabled": false, "app_id": "", "to": []}));
    Ok(Json(v).into_response())
}

async fn selfalert_put(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    who.require_superadmin()?;
    let b: Value = parse(&body)?;
    let v = crate::watchdog::save_cfg(&st, &b).await?;
    apps::audit(&st.db, &who.actor(), "selfalert.save", "selfalert").await;
    Ok(Json(v).into_response())
}

async fn msg_row(st: &St, app_id: Option<&str>, id: &str) -> R<sqlx::any::AnyRow> {
    let r = match app_id {
        Some(a) => st.db.one("SELECT * FROM outbox WHERE id = ? AND app_id = ?", p![id, a]).await?,
        None => st.db.one("SELECT * FROM outbox WHERE id = ?", p![id]).await?,
    };
    r.ok_or_else(|| ApiError::not_found("消息"))
}

async fn get_message(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let k = auth_key(&st, &h).await?;
    let r = msg_row(&st, Some(&k.app.id), &id).await?;
    Ok(Json(outbox::view(&st, &r, true).await?).into_response())
}

/// POST /v1/messages/{id}/recall: recall a sent app message within 24 hours.
async fn recall_message(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let k = auth_key(&st, &h).await?;
    if k.app.kind != "app" {
        return Err(ApiError::new(409, "NOT_APP", "撤回只用于自建应用消息", "用自建应用的 Key 调用"));
    }
    let r = msg_row(&st, Some(&k.app.id), &id).await?;
    if db::i(&r, "recalled_at") > 0 {
        return Err(ApiError::new(409, "ALREADY_RECALLED", "这条消息已经撤回过了", ""));
    }
    let msgid = db::os(&r, "wecom_msgid").ok_or_else(|| ApiError::new(409, "NOT_SENT", "这条消息还没发出成功，没有可撤回的 msgid", "等 state 变成 sent 再撤回"))?;
    let sent_at = db::i(&r, "sent_at");
    if sent_at > 0 && now_ms() - sent_at > 24 * 3600 * 1000 {
        return Err(ApiError::new(409, "RECALL_WINDOW_PASSED", "发出超过 24 小时的消息不能撤回", ""));
    }
    let tok = apps::token(&st, &k.app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    st.client.message_recall(&tok, &msgid).await.map_err(|e| apps::wecom_to_api(&e, "message/recall"))?;
    st.db.exec("UPDATE outbox SET recalled_at = ? WHERE id = ?", p![now_ms(), &id]).await?;
    Ok(Json(json!({"id": id, "recalled": true})).into_response())
}

/// POST /v1/cards/update: replace the card on a sent app message (button-click follow-up).
/// Body: {card: <template_card>, response_code? , to?: [userid], event_id?} — event_id fills
/// response_code and the recipient from the stored button-click event.
async fn card_update(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let k = auth_key(&st, &h).await?;
    if k.app.kind != "app" {
        return Err(ApiError::new(409, "NOT_APP", "卡片更新只用于自建应用消息", "用自建应用的 Key 调用"));
    }
    let b: Value = parse(&body)?;
    let mut response_code = b.get("response_code").and_then(Value::as_str).map(String::from);
    let mut to: Vec<String> = b.get("to").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if let Some(eid) = b.get("event_id").and_then(Value::as_str) {
        let ev = st.db.one("SELECT event_json FROM inbox WHERE id = ? AND app_id = ?", p![eid, &k.app.id]).await?.ok_or_else(|| ApiError::not_found("事件"))?;
        let ej: Value = serde_json::from_str(&db::s(&ev, "event_json")).unwrap_or(Value::Null);
        if response_code.is_none() {
            response_code = ej["fields"].get("ResponseCode").and_then(Value::as_str).map(String::from);
        }
        if to.is_empty() {
            if let Some(u) = ej.get("from_user").and_then(Value::as_str) {
                to = vec![u.to_string()];
            }
        }
    }
    let Some(rc) = response_code.filter(|s| !s.is_empty()) else {
        return Err(ApiError::bad("缺 response_code", "传 response_code，或传 event_id（按钮点击事件的 id，从 /v1/events 复制），网关自动取"));
    };
    let card = b.get("card").cloned().filter(|c| c.is_object()).ok_or_else(|| ApiError::bad("缺 card", "card 是新的 template_card 对象，整体替换原卡片"))?;
    if to.is_empty() {
        return Err(ApiError::bad("缺接收人", "传 to（userid 数组），或传 event_id 自动取点击人"));
    }
    let payload = json!({"touser": to.join("|"), "agentid": k.app.agent_id, "response_code": rc, "template_card": card});
    let tok = apps::token(&st, &k.app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    st.client.update_template_card(&tok, &payload).await.map_err(|e| apps::wecom_to_api(&e, "message/update_template_card"))?;
    Ok(Json(json!({"updated": true})).into_response())
}

async fn list_rows(st: &St, table: &str, app_id: Option<&str>, owner: Option<String>, q: &HashMap<String, String>, state_col: &str) -> R<Vec<sqlx::any::AnyRow>> {
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(50).clamp(1, 200);
    let mut sql = format!("SELECT * FROM {table} WHERE 1=1");
    let mut args = vec![];
    if let Some(a) = app_id.or(q.get("app_id").map(String::as_str)) {
        sql += " AND app_id = ?";
        args.extend(p![a]);
    }
    if let Some(o) = owner {
        sql += " AND app_id IN (SELECT id FROM apps WHERE owner_id = ?)";
        args.extend(p![o]);
    }
    if let Some(s) = q.get("state") {
        sql += &format!(" AND {state_col} = ?");
        args.extend(p![s.as_str()]);
    }
    sql += " ORDER BY created_at DESC LIMIT ?";
    args.extend(p![limit]);
    Ok(st.db.all(&sql, args).await?)
}

async fn list_messages(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let k = auth_key(&st, &h).await?;
    let rows = list_rows(&st, "outbox", Some(&k.app.id), None, &q, "state").await?;
    let mut out = vec![];
    for r in &rows {
        out.push(outbox::view(&st, r, false).await?);
    }
    Ok(Json(json!({"messages": out})).into_response())
}

async fn do_retry(st: &St, app_id: Option<&str>, id: &str) -> R {
    msg_row(st, app_id, id).await?;
    let n = st.db.exec("UPDATE outbox SET state = 'queued', attempts = 0, next_at = ?, lease_until = NULL WHERE id = ? AND state IN ('failed','dead')", p![now_ms(), id]).await?;
    if n == 0 {
        return Err(ApiError::new(409, "NOT_RETRYABLE", "只有 failed / dead 的消息可以重放", ""));
    }
    let r = msg_row(st, app_id, id).await?;
    Ok(json_resp(202, outbox::view(st, &r, false).await?))
}

async fn retry_message(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let k = auth_key(&st, &h).await?;
    do_retry(&st, Some(&k.app.id), &id).await
}

async fn upload_media_inner(st: &St, app_id: &str, mut mp: Multipart) -> R {
    let (mut data, mut filename, mut mime, mut kind) = (None, None, None, None);
    while let Some(f) = mp.next_field().await.map_err(|e| ApiError::bad(format!("multipart 解析失败: {e}"), ""))? {
        match f.name().unwrap_or("") {
            "file" => {
                filename = f.file_name().map(String::from);
                mime = f.content_type().map(String::from);
                data = Some(f.bytes().await.map_err(|e| ApiError::bad(format!("读取文件失败: {e}"), ""))?);
            }
            "type" => kind = Some(f.text().await.map_err(|e| ApiError::bad(e.to_string(), ""))?),
            _ => {}
        }
    }
    let data = data.ok_or_else(|| ApiError::bad("缺少 file 字段", "multipart/form-data，字段名 file"))?;
    let fname = filename.unwrap_or_else(|| "file".into());
    let mime = mime.unwrap_or_else(|| "application/octet-stream".into());
    let kind = kind.unwrap_or_else(|| media::infer_kind(&mime, &fname).to_string());
    media::validate(&kind, data.len())?;
    let id = media::save(st, app_id, "up", &kind, Some(&fname), Some(&mime), &data, None).await?;
    let r = media::get(st, app_id, &id).await?;
    Ok(json_resp(201, media::view(&r)))
}

async fn upload_media(State(st): State<St>, h: HeaderMap, mp: Multipart) -> R {
    let k = auth_key(&st, &h).await?;
    upload_media_inner(&st, &k.app.id, mp).await
}

async fn download_media(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let k = auth_key(&st, &h).await?;
    let m = media::get(&st, &k.app.id, &id).await?;
    let bytes = tokio::fs::read(db::s(&m, "path")).await.map_err(|_| ApiError::new(404, "MEDIA_NOT_FOUND", "媒体文件已被清理", "重新上传"))?;
    let name = db::os(&m, "filename").unwrap_or_else(|| "file".into()).replace(['"', '\r', '\n'], "_");
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, db::os(&m, "mime").unwrap_or_else(|| "application/octet-stream".into()))
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))
        .header("x-content-type-options", "nosniff")
        .body(Body::from(bytes))
        .unwrap())
}

async fn list_events(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let k = auth_key(&st, &h).await?;
    let since: i64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(50).clamp(1, 200);
    let rows = st.db.all("SELECT * FROM inbox WHERE app_id = ? AND created_at > ? ORDER BY created_at ASC LIMIT ?", p![&k.app.id, since, limit]).await?;
    Ok(Json(json!({"events": rows.iter().map(inbox::view).collect::<Vec<_>>()})).into_response())
}

async fn do_replay(st: &St, app_id: Option<&str>, id: &str) -> R {
    let n = match app_id {
        Some(a) => st.db.exec("UPDATE inbox SET state = 'pending', attempts = 0, next_at = ?, lease_until = NULL WHERE id = ? AND app_id = ? AND state IN ('dead','delivered','stored')", p![now_ms(), id, a]).await?,
        None => st.db.exec("UPDATE inbox SET state = 'pending', attempts = 0, next_at = ?, lease_until = NULL WHERE id = ? AND state IN ('dead','delivered','stored')", p![now_ms(), id]).await?,
    };
    if n == 0 {
        return Err(ApiError::new(409, "NOT_REPLAYABLE", "事件不存在或正在投递中", ""));
    }
    Ok(json_resp(202, json!({"id": id, "state": "pending"})))
}

async fn replay_event(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let k = auth_key(&st, &h).await?;
    do_replay(&st, Some(&k.app.id), &id).await
}

// ---------------------------------------------------------------- admin API

#[derive(Deserialize)]
struct AppIn {
    name: String,
    #[serde(default)]
    corp_id: String,
    #[serde(default)]
    agent_id: i64,
    #[serde(default)]
    secret: String,
    callback_token: Option<String>,
    callback_aes_key: Option<String>,
    event_webhook_url: Option<String>,
    event_webhook_secret: Option<String>,
    #[serde(default)]
    skip_verify: bool,
    kind: Option<String>,
    webhook_url: Option<String>,
    aibot_mode: Option<String>,
    bot_id: Option<String>,
    welcome_text: Option<String>,
    #[serde(default)]
    auto_stream: bool,
    stream_placeholder: Option<String>,
}

/// Event webhook targets must be http(s). Non-owner users may not point it at loopback / private / link-local
/// addresses (SSRF into the host or docker network); owners may (e.g. an internal service).
fn check_hook_url(u: &str, owner: bool) -> R<()> {
    let bad = || ApiError::bad("event_webhook_url 必须是 http(s) 地址", "");
    let url = url::Url::parse(u).map_err(|_| bad())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(bad());
    }
    if owner {
        return Ok(());
    }
    let internal = match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local") || d.ends_with(".internal") || !d.contains('.')
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() || ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified() || (ip.segments()[0] & 0xfe00) == 0xfc00 || (ip.segments()[0] & 0xffc0) == 0xfe80,
        None => true,
    };
    if internal {
        return Err(ApiError::new(403, "WEBHOOK_TARGET_FORBIDDEN", "事件转发地址不能指向内网/本机地址", "使用公网可访问的地址，或让 owner 来配置"));
    }
    Ok(())
}

fn check_aes_key(k: &str) -> R<()> {
    wecom_crypto::Crypto::new("t", k, "x").map(|_| ()).map_err(|_| ApiError::new(400, "BAD_AES_KEY", "EncodingAESKey 必须是 43 位 base64", "在企业微信后台「接收消息」里复制，或点随机获取"))
}

async fn app_create(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    let b: AppIn = parse(&body)?;
    let robot = b.kind.as_deref() == Some("robot");
    if robot {
        return create_robot(&st, &who, &b).await;
    }
    if b.kind.as_deref() == Some("aibot") {
        return create_aibot(&st, &who, &b).await;
    }
    if b.kind.as_deref() == Some("kf") {
        return create_kf(&st, &who, &b).await;
    }
    if let Some(k) = b.kind.as_deref() {
        if k != "app" {
            return Err(ApiError::bad("kind 只能是 app / robot / aibot / kf", ""));
        }
    }
    if b.name.trim().is_empty() || b.corp_id.trim().is_empty() || b.secret.is_empty() {
        return Err(ApiError::bad("name / corp_id / secret 不能为空", ""));
    }
    if let Some(k) = &b.callback_aes_key {
        check_aes_key(k)?;
    }
    if let Some(u) = &b.event_webhook_url {
        check_hook_url(u, who.owner)?;
    }
    let (mut status, mut verified) = ("unverified", None);
    if !b.skip_verify {
        verified = Some(apps::verify(&st.client, &b.corp_id, b.agent_id, &b.secret).await?);
        status = "active";
    }
    let id = secure::new_id("app");
    let ver = st.keys.current();
    let hook_secret = match (&b.event_webhook_url, &b.event_webhook_secret) {
        (Some(_), Some(s)) if !s.is_empty() => Some(s.clone()),
        (Some(_), _) => Some(secure::random_hex(24)),
        _ => None,
    };
    let (au, ap, at, an) = match &verified {
        Some(v) => (serde_json::to_string(&v.users).unwrap(), serde_json::to_string(&v.parties).unwrap(), serde_json::to_string(&v.tags).unwrap(), Some(v.app_name.clone())),
        None => ("[]".into(), "[]".into(), "[]".into(), None),
    };
    let n = st
        .db
        .exec(
            "INSERT INTO apps (id, name, corp_id, agent_id, secret_enc, key_version, cb_token, cb_aes_key_enc, hook_url, hook_secret_enc, app_name, allow_users, allow_parties, allow_tags, status, enabled, last_verified_at, created_at, owner_id) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![
                id.clone(), b.name.trim(), b.corp_id.trim(), b.agent_id,
                st.keys.encrypt(ver, b.secret.as_bytes(), "secret", &id), ver,
                b.callback_token.clone(),
                b.callback_aes_key.as_ref().map(|k| st.keys.encrypt(ver, k.as_bytes(), "cb_aes_key", &id)),
                b.event_webhook_url.clone(),
                hook_secret.as_ref().map(|s| st.keys.encrypt(ver, s.as_bytes(), "hook_secret", &id)),
                an, au, ap, at, status, 1i64,
                verified.as_ref().map(|_| now_ms()), now_ms(), crate::auth::default_owner(&st, &who).await
            ],
        )
        .await?;
    if n == 0 {
        return Err(ApiError::new(409, "APP_EXISTS", "这个 corp_id + agent_id 已经添加过了", "用 PATCH 更新它"));
    }
    apps::audit(&st.db, &who.actor(), "app.create", &id).await;
    let app = apps::load(&st.db, &id).await?;
    let mut v = app.view(&st.cfg.public_base);
    if let (Some(_), Some(s)) = (&b.event_webhook_url, &hook_secret) {
        v["event_webhook_secret"] = json!(s); // shown once
    }
    Ok(json_resp(201, v))
}

async fn app_list(State(st): State<St>, h: HeaderMap) -> R {
    let who = admin(&st, &h).await?;
    let rows = match who.owner_filter() {
        None => st.db.all("SELECT * FROM apps ORDER BY created_at DESC", vec![]).await?,
        Some(o) => st.db.all("SELECT * FROM apps WHERE owner_id = ? ORDER BY created_at DESC", p![o]).await?,
    };
    Ok(Json(json!({"apps": rows.iter().map(|r| AppRow::from_row(r).view(&st.cfg.public_base)).collect::<Vec<_>>()})).into_response())
}

async fn app_get(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    Ok(Json(apps::load(&st.db, &id).await?.view(&st.cfg.public_base)).into_response())
}

async fn app_patch(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    let app = apps::load(&st.db, &id).await?;
    let b: Value = parse(&body)?;
    let ver = st.keys.current();
    let mut shown_secret = None;
    if let Some(n) = b.get("name").and_then(Value::as_str) {
        st.db.exec("UPDATE apps SET name = ? WHERE id = ?", p![n, &id]).await?;
    }
    if let Some(e) = b.get("enabled").and_then(Value::as_bool) {
        st.db.exec("UPDATE apps SET enabled = ? WHERE id = ?", p![e as i64, &id]).await?;
    }
    if let Some(o) = b.get("owner_id").and_then(Value::as_str) {
        who.require_superadmin()?;
        let ok = st.db.count("SELECT COUNT(*) FROM users WHERE id = ? AND disabled = 0 AND approval = 'approved'", p![o]).await? > 0;
        if !ok {
            return Err(ApiError::bad("owner_id 不是一个可用的用户", "先在「用户」里确认该用户已批准且未停用"));
        }
        st.db.exec("UPDATE apps SET owner_id = ? WHERE id = ?", p![o, &id]).await?;
        apps::audit(&st.db, &who.actor(), "app.owner_change", &id).await;
    }
    if let Some(s) = b.get("secret").and_then(Value::as_str).filter(|s| !s.is_empty() && !app.is_aibot()) {
        let v = apps::verify(&st.client, &app.corp_id, app.agent_id, s).await?;
        st.db
            .exec(
                "UPDATE apps SET secret_enc = ?, key_version = ?, status = 'active', error_code = NULL, app_name = ?, allow_users = ?, allow_parties = ?, allow_tags = ?, last_verified_at = ? WHERE id = ?",
                p![st.keys.encrypt(ver, s.as_bytes(), "secret", &id), ver, v.app_name, serde_json::to_string(&v.users).unwrap(), serde_json::to_string(&v.parties).unwrap(), serde_json::to_string(&v.tags).unwrap(), now_ms(), &id],
            )
            .await?;
        // other encrypted columns were written under the old key version: re-encrypt them with this one
        if let Some(k) = app.cb_aes_key(&st) {
            st.db.exec("UPDATE apps SET cb_aes_key_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, k.as_bytes(), "cb_aes_key", &id), &id]).await?;
        }
        if let Some(hs) = app.hook_secret(&st) {
            st.db.exec("UPDATE apps SET hook_secret_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, hs.as_bytes(), "hook_secret", &id), &id]).await?;
        }
    }
    let ver = apps::load(&st.db, &id).await?.key_version;
    if let Some(t) = b.get("callback_token").and_then(Value::as_str) {
        st.db.exec("UPDATE apps SET cb_token = ? WHERE id = ?", p![if t.is_empty() { None } else { Some(t.to_string()) }, &id]).await?;
    }
    if let Some(k) = b.get("callback_aes_key").and_then(Value::as_str) {
        if k.is_empty() {
            st.db.exec("UPDATE apps SET cb_aes_key_enc = NULL WHERE id = ?", p![&id]).await?;
        } else {
            check_aes_key(k)?;
            st.db.exec("UPDATE apps SET cb_aes_key_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, k.as_bytes(), "cb_aes_key", &id), &id]).await?;
        }
    }
    if let Some(u) = b.get("event_webhook_url").and_then(Value::as_str) {
        if u.is_empty() {
            st.db.exec("UPDATE apps SET hook_url = NULL, hook_secret_enc = NULL WHERE id = ?", p![&id]).await?;
        } else {
            check_hook_url(u, who.owner)?;
            st.db.exec("UPDATE apps SET hook_url = ? WHERE id = ?", p![u, &id]).await?;
            let need_secret = b.get("event_webhook_secret").is_none() && apps::load(&st.db, &id).await?.hook_secret_enc.is_none();
            if need_secret {
                let s = secure::random_hex(24);
                st.db.exec("UPDATE apps SET hook_secret_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, s.as_bytes(), "hook_secret", &id), &id]).await?;
                shown_secret = Some(s);
            }
        }
    }
    if let Some(s) = b.get("event_webhook_secret").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        st.db.exec("UPDATE apps SET hook_secret_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, s.as_bytes(), "hook_secret", &id), &id]).await?;
    }
    let mut shown_cb = None;
    if app.is_aibot() {
        shown_cb = patch_aibot(&st, &app, &b).await?;
    }
    apps::audit(&st.db, &who.actor(), "app.update", &id).await;
    let mut v = apps::load(&st.db, &id).await?.view(&st.cfg.public_base);
    if let Some(s) = shown_secret {
        v["event_webhook_secret"] = json!(s);
    }
    if let Some((t, k)) = shown_cb {
        v["callback_token"] = json!(t);
        v["callback_aes_key"] = json!(k);
    }
    Ok(Json(v).into_response())
}

async fn app_delete(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    apps::load(&st.db, &id).await?;
    st.aibot.stop(&st, &id).await;
    for t in ["api_keys", "outbox", "inbox", "media", "aibot_ctx", "aibot_stream"] {
        if t == "media" {
            let rows = st.db.all("SELECT path FROM media WHERE app_id = ?", p![&id]).await?;
            for r in rows {
                let _ = tokio::fs::remove_file(db::s(&r, "path")).await;
            }
        }
        st.db.exec(&format!("DELETE FROM {t} WHERE app_id = ?"), p![&id]).await?;
    }
    st.db.exec("DELETE FROM apps WHERE id = ?", p![&id]).await?;
    apps::audit(&st.db, &who.actor(), "app.delete", &id).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Connectivity self-check: gettoken + agent/get, plus whether the callback is configured.
async fn app_verify(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    apps::not_robot(&apps::load(&st.db, &id).await?)?;
    let app = apps::load(&st.db, &id).await?;
    let secret = app.secret(&st).map_err(ApiError::internal)?;
    match apps::verify(&st.client, &app.corp_id, app.agent_id, &secret).await {
        Ok(v) => {
            st.db
                .exec(
                    "UPDATE apps SET status = 'active', error_code = NULL, app_name = ?, allow_users = ?, allow_parties = ?, allow_tags = ?, last_verified_at = ? WHERE id = ?",
                    p![v.app_name, serde_json::to_string(&v.users).unwrap(), serde_json::to_string(&v.parties).unwrap(), serde_json::to_string(&v.tags).unwrap(), now_ms(), &id],
                )
                .await?;
            Ok(Json(apps::load(&st.db, &id).await?.view(&st.cfg.public_base)).into_response())
        }
        Err(e) => {
            if e.code != "UPSTREAM_UNAVAILABLE" {
                st.db.exec("UPDATE apps SET status = 'invalid', error_code = ? WHERE id = ?", p![e.code.clone(), &id]).await?;
            }
            Err(e)
        }
    }
}

/// The app's real config on the WeCom side (agent/get), plus the corp-wide app list (agent/list).
/// Menu bodies must be an object with 1-3 top-level buttons; finer rules (types,
/// sub-buttons, lengths) are left to WeCom so its error texts pass through unchanged.
fn check_menu_body(v: &Value) -> R<()> {
    let ok = v.get("button").and_then(|b| b.as_array()).is_some_and(|b| !b.is_empty() && b.len() <= 3);
    if !ok {
        return Err(ApiError::bad("菜单 JSON 必须是含 1-3 个一级 button 的对象", "格式见企业微信「自定义菜单」文档"));
    }
    Ok(())
}

/// Custom menu pass-through: PUT creates/replaces, GET inspects, DELETE removes.
/// The menu lives on WeCom's side; the gateway stores nothing.
async fn app_menu_put(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    let app = apps::load(&st.db, &id).await?;
    who.can(&app)?;
    apps::not_robot(&app)?;
    let b: Value = parse(&body)?;
    check_menu_body(&b)?;
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let v = st.client.menu_create(&tok, &b).await.map_err(|e| apps::wecom_to_api(&e, "menu/create"))?;
    Ok(Json(v).into_response())
}

async fn app_menu_get(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let app = apps::load(&st.db, &id).await?;
    who.can(&app)?;
    apps::not_robot(&app)?;
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let v = st.client.menu_get(&tok).await.map_err(|e| apps::wecom_to_api(&e, "menu/get"))?;
    Ok(Json(v).into_response())
}

async fn app_menu_delete(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let app = apps::load(&st.db, &id).await?;
    who.can(&app)?;
    apps::not_robot(&app)?;
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let v = st.client.menu_delete(&tok).await.map_err(|e| apps::wecom_to_api(&e, "menu/delete"))?;
    Ok(Json(v).into_response())
}

async fn app_wecom_agent(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let app = apps::load(&st.db, &id).await?;
    who.can(&app)?;
    apps::not_robot(&app)?;
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let detail = st.client.agent_get(&tok, app.agent_id).await.map_err(|e| apps::wecom_to_api(&e, "agent/get"))?;
    let list = st.client.agent_list(&tok).await.map_err(|e| apps::wecom_to_api(&e, "agent/list"))?;
    Ok(Json(json!({"agent": detail, "corp_agents": list.get("agentlist").cloned().unwrap_or(Value::Null)})).into_response())
}

/// Push profile changes to WeCom (agent/set): name / description / logo / visibility.
async fn app_wecom_set(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    let app = apps::load(&st.db, &id).await?;
    who.can(&app)?;
    apps::not_robot(&app)?;
    let b: Value = parse(&body)?;
    let mut payload = json!({"agentid": app.agent_id});
    let mut n = 0;
    if let Some(v) = b.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        payload["name"] = json!(v);
        n += 1;
    }
    if let Some(v) = b.get("description").and_then(Value::as_str) {
        payload["description"] = json!(v);
        n += 1;
    }
    if let Some(v) = b.get("logo_media_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        payload["logo_mediaid"] = json!(v);
        n += 1;
    }
    if let Some(u) = b.get("allow_users").and_then(Value::as_array) {
        payload["allow_userinfos"] = json!({"user": u.iter().filter_map(|x| x.as_str()).map(|x| json!({"userid": x})).collect::<Vec<_>>()});
        n += 1;
    }
    if n == 0 {
        return Err(ApiError::bad("没有要同步的字段", "可同步：name、description、logo_media_id、allow_users"));
    }
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    st.client.agent_set(&tok, &payload).await.map_err(|e| apps::wecom_to_api(&e, "agent/set"))?;
    if let Some(v) = b.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        st.db.exec("UPDATE apps SET name = ? WHERE id = ?", p![v, &id]).await?;
    }
    apps::audit(&st.db, &who.actor(), "app.wecom_set", &id).await;
    Ok(Json(json!({"ok": true})).into_response())
}

/// WeCom's published egress IPs: callback sources (advisory /cb check) and API servers.
async fn app_wecom_ips(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let app = apps::load(&st.db, &id).await?;
    who.can(&app)?;
    apps::not_robot(&app)?;
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let cb = st.client.get_callback_ip(&tok).await.map_err(|e| apps::wecom_to_api(&e, "getcallbackip"))?;
    let api = st.client.get_api_domain_ip(&tok).await.map_err(|e| apps::wecom_to_api(&e, "get_api_domain_ip"))?;
    let ips: Vec<String> = cb.get("ip_list").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    st.cb_ips.lock().unwrap().insert(app.id.clone(), (ips.clone(), std::time::Instant::now()));
    Ok(Json(json!({"callback_ips": ips, "api_domain_ips": api.get("ip_list").cloned().unwrap_or(Value::Null)})).into_response())
}

async fn app_users(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    apps::not_robot(&apps::load(&st.db, &id).await?)?;
    let app = apps::load(&st.db, &id).await?;
    let tok = apps::token(&st, &app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let mut users: Vec<Value> = vec![];
    let parties: Vec<String> = serde_json::from_str(&app.allow_parties).unwrap_or_default();
    for d in parties {
        let v = st.client.user_simplelist(&tok, &d).await.map_err(|e| apps::wecom_to_api(&e, "user/simplelist"))?;
        for u in v.get("userlist").and_then(Value::as_array).cloned().unwrap_or_default() {
            users.push(json!({"userid": u["userid"], "name": u["name"]}));
        }
    }
    let direct: Vec<String> = serde_json::from_str(&app.allow_users).unwrap_or_default();
    for u in direct {
        if !users.iter().any(|x| x["userid"] == json!(u)) {
            users.push(json!({"userid": u, "name": null}));
        }
    }
    Ok(Json(json!({"users": users})).into_response())
}

#[derive(Deserialize)]
struct KeyIn {
    name: String,
    rate_limit_per_min: Option<i64>,
    expires_in_days: Option<i64>,
    allowed_ips: Option<String>,
}

async fn key_create(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    apps::load(&st.db, &id).await?;
    let b: KeyIn = parse(&body)?;
    let raw = secure::new_api_key();
    let kid = secure::new_id("key");
    let now = now_ms();
    let exp = b.expires_in_days.filter(|d| *d > 0).map(|d| now + d * 86_400_000);
    let rate = b.rate_limit_per_min.unwrap_or(60).clamp(1, 100_000);
    let ips = match b.allowed_ips.as_deref().map(check_allowed_ips).transpose()? { Some(s) if !s.is_empty() => Some(s), _ => None };
    st.db
        .exec("INSERT INTO api_keys (id, app_id, name, prefix, key_hash, rate_limit_per_min, expires_at, created_at, allowed_ips) VALUES (?,?,?,?,?,?,?,?,?)", p![kid.clone(), &id, b.name, raw[..12].to_string(), secure::sha256(raw.as_bytes()), rate, exp, now, ips.clone()])
        .await?;
    apps::audit(&st.db, &who.actor(), "key.create", &kid).await;
    Ok(json_resp(201, json!({"id": kid, "app_id": id, "key": raw, "rate_limit_per_min": rate, "expires_at": exp, "allowed_ips": ips, "note": "key 只显示这一次"})))
}

fn key_view(r: &sqlx::any::AnyRow) -> Value {
    json!({"id": db::s(r, "id"), "app_id": db::s(r, "app_id"), "name": db::s(r, "name"), "prefix": db::s(r, "prefix"), "rate_limit_per_min": db::i(r, "rate_limit_per_min"), "allowed_ips": db::os(r, "allowed_ips"), "expires_at": db::oi(r, "expires_at"), "last_used_at": db::oi(r, "last_used_at"), "revoked_at": db::oi(r, "revoked_at"), "created_at": db::i(r, "created_at")})
}

async fn key_list(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    let rows = st.db.all("SELECT * FROM api_keys WHERE app_id = ? ORDER BY created_at DESC", p![&id]).await?;
    Ok(Json(json!({"keys": rows.iter().map(key_view).collect::<Vec<_>>()})).into_response())
}

async fn key_revoke(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let krow = st.db.one("SELECT app_id FROM api_keys WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("Key"))?;
    who.can(&apps::load(&st.db, &db::s(&krow, "app_id")).await?)?;
    let n = st.db.exec("UPDATE api_keys SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL", p![now_ms(), &id]).await?;
    if n == 0 {
        return Err(ApiError::not_found("Key"));
    }
    apps::audit(&st.db, &who.actor(), "key.revoke", &id).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn admin_send(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, body: axum::body::Bytes) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    let app = apps::load(&st.db, &id).await?;
    do_send(&st, &app, None, None, &h, &q, &body).await
}

async fn admin_media(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, mp: Multipart) -> R {
    let who = admin(&st, &h).await?;
    who.can(&apps::load(&st.db, &id).await?)?;
    upload_media_inner(&st, &id, mp).await
}

async fn admin_messages(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let who = admin(&st, &h).await?;
    let rows = list_rows(&st, "outbox", None, who.owner_filter(), &q, "state").await?;
    let mut out = vec![];
    for r in &rows {
        out.push(outbox::view(&st, r, false).await?);
    }
    Ok(Json(json!({"messages": out})).into_response())
}

async fn admin_message(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let r0 = msg_row(&st, None, &id).await?;
    who.can(&apps::load(&st.db, &db::s(&r0, "app_id")).await?)?;
    let r = msg_row(&st, None, &id).await?;
    Ok(Json(outbox::view(&st, &r, true).await?).into_response())
}

async fn admin_retry(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let r0 = msg_row(&st, None, &id).await?;
    who.can(&apps::load(&st.db, &db::s(&r0, "app_id")).await?)?;
    do_retry(&st, None, &id).await
}

async fn admin_events(State(st): State<St>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> R {
    let who = admin(&st, &h).await?;
    let rows = list_rows(&st, "inbox", None, who.owner_filter(), &q, "state").await?;
    Ok(Json(json!({"events": rows.iter().map(inbox::view).collect::<Vec<_>>()})).into_response())
}

async fn admin_replay(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let who = admin(&st, &h).await?;
    let r0 = st.db.one("SELECT app_id FROM inbox WHERE id = ?", p![&id]).await?.ok_or_else(|| ApiError::not_found("事件"))?;
    who.can(&apps::load(&st.db, &db::s(&r0, "app_id")).await?)?;
    do_replay(&st, None, &id).await
}

async fn create_robot(st: &St, who: &crate::auth::Principal, b: &AppIn) -> R {
    let url = b.webhook_url.clone().unwrap_or_default();
    if !apps::valid_robot_url(st.cfg.wecom_base.as_deref(), &url) {
        return Err(ApiError::new(400, "INVALID_WEBHOOK", "群机器人 Webhook 地址无效", "在群聊 → 群机器人 里重新复制完整地址：https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..."));
    }
    if b.name.trim().is_empty() {
        return Err(ApiError::bad("name 不能为空", ""));
    }
    let id = secure::new_id("app");
    let ver = st.keys.current();
    let n = st
        .db
        .exec(
            "INSERT INTO apps (id, name, kind, corp_id, agent_id, secret_enc, key_version, status, enabled, created_at, owner_id) VALUES (?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![id.clone(), b.name.trim(), "robot", format!("robot:{id}"), 0i64, st.keys.encrypt(ver, url.as_bytes(), "secret", &id), ver, "active", 1i64, now_ms(), crate::auth::default_owner(&st, &who).await],
        )
        .await?;
    if n == 0 {
        return Err(ApiError::new(409, "APP_EXISTS", "已存在", ""));
    }
    apps::audit(&st.db, &who.actor(), "app.create", &id).await;
    Ok(json_resp(201, apps::load(&st.db, &id).await?.view(&st.cfg.public_base)))
}

// ---------------------------------------------------------------- smart robot (aibot)

async fn aibot_cb_verify(State(st): State<St>, Path(app_id): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap) -> R<Response> {
    check_cb_source(&st, &app_id, &h);
    let echo = crate::aibot::cb_verify(&st, &app_id, &cb_query(&q)).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], echo).into_response())
}

async fn aibot_cb_receive(State(st): State<St>, Path(app_id): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: String) -> R<Response> {
    check_cb_source(&st, &app_id, &h);
    match crate::aibot::cb_receive(&st, &app_id, &cb_query(&q), &body).await? {
        Some(reply) => Ok(([(header::CONTENT_TYPE, "application/json; charset=utf-8")], reply).into_response()),
        None => Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], "").into_response()),
    }
}

async fn aibot_stream_create(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let k = auth_key(&st, &h).await?;
    aibot_only(&k.app)?;
    let b: Value = parse(&body)?;
    Ok(json_resp(201, crate::aibot::stream_create(&st, &k.app, &b).await?))
}

async fn aibot_stream_patch(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let k = auth_key(&st, &h).await?;
    aibot_only(&k.app)?;
    let b: Value = parse(&body)?;
    Ok(Json(crate::aibot::stream_patch(&st, &k.app, &id, &b).await?).into_response())
}

async fn aibot_card_update(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let k = auth_key(&st, &h).await?;
    aibot_only(&k.app)?;
    let b: Value = parse(&body)?;
    Ok(Json(crate::aibot::card_update(&st, &k.app, &b).await?).into_response())
}

fn aibot_only(app: &AppRow) -> R<()> {
    if !app.is_aibot() {
        return Err(ApiError::new(409, "NOT_AIBOT", "这个接口只用于智能机器人应用", "用智能机器人应用的 Key 调用"));
    }
    Ok(())
}

async fn aibot_app(st: &St, h: &HeaderMap, id: &str) -> R<AppRow> {
    let who = admin(st, h).await?;
    let app = apps::load(&st.db, id).await?;
    who.can(&app)?;
    aibot_only(&app)?;
    Ok(app)
}

async fn aibot_reconnect(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let app = aibot_app(&st, &h, &id).await?;
    if !app.is_long_conn() {
        return Err(ApiError::new(409, "NOT_LONG_CONN", "只有长连接模式的智能机器人有连接可重连", ""));
    }
    if !app.enabled {
        return Err(ApiError::new(409, "APP_DISABLED", "应用已停用", "先启用应用"));
    }
    st.aibot.start(&st, &id);
    apps::audit(&st.db, "console", "aibot.reconnect", &id).await;
    Ok(json_resp(202, json!({"id": id, "conn_state": "connecting"})))
}

async fn aibot_selftest(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let app = aibot_app(&st, &h, &id).await?;
    if app.aibot_mode.as_deref() != Some("url_cb") {
        return Err(ApiError::new(409, "NOT_URL_CB", "只有 URL 回调模式有回调自检", ""));
    }
    Ok(Json(crate::aibot::selftest(&st, &app).await?).into_response())
}

async fn aibot_chats(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    aibot_app(&st, &h, &id).await?;
    Ok(Json(crate::aibot::chats(&st, &id).await?).into_response())
}

fn gen_callback_creds() -> (String, String) {
    use rand::distributions::{Alphanumeric, DistString};
    let mut r = rand::thread_rng();
    (Alphanumeric.sample_string(&mut r, 24), Alphanumeric.sample_string(&mut r, 43))
}

async fn create_aibot(st: &St, who: &crate::auth::Principal, b: &AppIn) -> R {
    if b.name.trim().is_empty() {
        return Err(ApiError::bad("name 不能为空", ""));
    }
    let mode = match b.aibot_mode.as_deref() {
        Some(m @ ("long_conn" | "url_cb")) => m,
        _ => return Err(ApiError::bad("aibot_mode 必须是 long_conn 或 url_cb", "长连接需要 BotID + Secret；URL 回调需要公网地址")),
    };
    if let Some(u) = &b.event_webhook_url {
        check_hook_url(u, who.owner)?;
    }
    let id = secure::new_id("app");
    let ver = st.keys.current();
    let mut shown_cb = None;
    let (secret, token, key, bot_id): (String, Option<String>, Option<String>, Option<String>) = if mode == "long_conn" {
        let bot = b.bot_id.clone().unwrap_or_default();
        if bot.trim().is_empty() || b.secret.is_empty() {
            return Err(ApiError::bad("长连接模式需要 bot_id 和 secret", "企业微信后台 → 智能机器人 → API 模式 → 长连接，复制 BotID 和 Secret"));
        }
        (b.secret.clone(), None, None, Some(bot.trim().to_string()))
    } else {
        if let Some(k) = &b.callback_aes_key {
            check_aes_key(k)?;
        }
        let (gt, gk) = gen_callback_creds();
        let token = b.callback_token.clone().filter(|t| !t.is_empty()).unwrap_or(gt);
        let key = b.callback_aes_key.clone().filter(|k| !k.is_empty()).unwrap_or(gk);
        shown_cb = Some((token.clone(), key.clone()));
        (String::new(), Some(token), Some(key), b.bot_id.clone().filter(|s| !s.is_empty()))
    };
    let hook_secret = match (&b.event_webhook_url, &b.event_webhook_secret) {
        (Some(_), Some(s)) if !s.is_empty() => Some(s.clone()),
        (Some(_), _) => Some(secure::random_hex(24)),
        _ => None,
    };
    st.db
        .exec(
            "INSERT INTO apps (id, name, kind, corp_id, agent_id, secret_enc, key_version, cb_token, cb_aes_key_enc, hook_url, hook_secret_enc, status, enabled, created_at, owner_id, aibot_mode, bot_id, welcome_text, auto_stream, conn_state, stream_placeholder) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            p![
                id.clone(), b.name.trim(), "aibot", format!("aibot:{id}"), 0i64,
                st.keys.encrypt(ver, secret.as_bytes(), "secret", &id), ver,
                token,
                key.as_ref().map(|k| st.keys.encrypt(ver, k.as_bytes(), "cb_aes_key", &id)),
                b.event_webhook_url.clone(),
                hook_secret.as_ref().map(|s| st.keys.encrypt(ver, s.as_bytes(), "hook_secret", &id)),
                "active", 1i64, now_ms(), crate::auth::default_owner(&st, &who).await, mode, bot_id,
                b.welcome_text.clone().filter(|w| !w.is_empty()), b.auto_stream as i64,
                if mode == "long_conn" { Some("connecting") } else { None },
                b.stream_placeholder.clone().filter(|w| !w.is_empty())
            ],
        )
        .await?;
    let mut warning = None;
    if mode == "long_conn" {
        st.aibot.start(st, &id);
        if !b.skip_verify {
            // Try the subscription right now so a wrong BotID / Secret is reported while the form is still open.
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(st.cfg.aibot_resp_timeout_secs + 6);
            loop {
                let app = apps::load(&st.db, &id).await?;
                match app.conn_state.as_deref() {
                    Some("connected") => break,
                    Some("auth_failed") => {
                        let detail = app.last_error.clone().unwrap_or_default();
                        st.aibot.stop(st, &id).await;
                        let _ = st.db.exec("DELETE FROM apps WHERE id = ?", p![&id]).await;
                        let i = crate::errors::platform("AIBOT_AUTH_FAILED").unwrap();
                        return Err(ApiError::new(400, "AIBOT_AUTH_FAILED", i.message, i.fix).with_detail(json!({"reason": detail})));
                    }
                    Some("connecting") if app.last_error.is_some() => {
                        // Not a credentials problem (those end in auth_failed): the link itself is down. Keep the app and say so.
                        warning = app.last_error.clone();
                        break;
                    }
                    _ => {}
                }
                if tokio::time::Instant::now() >= deadline {
                    warning = Some(app.last_error.unwrap_or_else(|| "还没连上企业微信，网关会继续重连".into()));
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    apps::audit(&st.db, &who.actor(), "app.create", &id).await;
    let mut v = apps::load(&st.db, &id).await?.view(&st.cfg.public_base);
    if let Some((t, k)) = shown_cb {
        v["callback_token"] = json!(t);
        v["callback_aes_key"] = json!(k);
        v["note"] = json!("Token 和 EncodingAESKey 只显示这一次：把它们和回调 URL 一起填进企业微信后台智能机器人的「接收消息 URL」");
    }
    if let (Some(_), Some(s)) = (&b.event_webhook_url, &hook_secret) {
        v["event_webhook_secret"] = json!(s);
    }
    if let Some(w) = warning {
        v["connection_warning"] = json!(w);
    }
    Ok(json_resp(201, v))
}

/// Smart-robot specific PATCH fields. Returns freshly generated callback credentials (shown once), if any.
async fn patch_aibot(st: &St, app: &AppRow, b: &Value) -> R<Option<(String, String)>> {
    let id = &app.id;
    let mut restart = b.get("enabled").is_some();
    if let Some(w) = b.get("welcome_text").and_then(Value::as_str) {
        st.db.exec("UPDATE apps SET welcome_text = ? WHERE id = ?", p![if w.is_empty() { None } else { Some(w.to_string()) }, id]).await?;
    }
    if let Some(a) = b.get("sync_reply").and_then(Value::as_bool) {
        st.db.exec("UPDATE apps SET sync_reply = ? WHERE id = ?", p![a as i64, id]).await?;
    }
    if let Some(a) = b.get("auto_stream").and_then(Value::as_bool) {
        st.db.exec("UPDATE apps SET auto_stream = ? WHERE id = ?", p![a as i64, id]).await?;
    }
    if let Some(w) = b.get("stream_placeholder").and_then(Value::as_str) {
        st.db.exec("UPDATE apps SET stream_placeholder = ? WHERE id = ?", p![if w.is_empty() { None } else { Some(w.to_string()) }, id]).await?;
    }
    if let Some(bot) = b.get("bot_id").and_then(Value::as_str) {
        st.db.exec("UPDATE apps SET bot_id = ? WHERE id = ?", p![if bot.is_empty() { None } else { Some(bot.to_string()) }, id]).await?;
        restart = true;
    }
    if let Some(m) = b.get("aibot_mode").and_then(Value::as_str) {
        if !matches!(m, "long_conn" | "url_cb") {
            return Err(ApiError::bad("aibot_mode 必须是 long_conn 或 url_cb", ""));
        }
        if Some(m) != app.aibot_mode.as_deref() {
            st.db.exec("UPDATE apps SET aibot_mode = ?, conn_state = NULL, last_error = NULL WHERE id = ?", p![m, id]).await?;
            restart = true;
        }
    }
    let ver = st.keys.current();
    if let Some(sec) = b.get("secret").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        // Re-encrypt every encrypted column under the current key version so they stay readable together.
        st.db.exec("UPDATE apps SET secret_enc = ?, key_version = ? WHERE id = ?", p![st.keys.encrypt(ver, sec.as_bytes(), "secret", id), ver, id]).await?;
        if let Some(k) = app.cb_aes_key(st) {
            st.db.exec("UPDATE apps SET cb_aes_key_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, k.as_bytes(), "cb_aes_key", id), id]).await?;
        }
        if let Some(hs) = app.hook_secret(st) {
            st.db.exec("UPDATE apps SET hook_secret_enc = ? WHERE id = ?", p![st.keys.encrypt(ver, hs.as_bytes(), "hook_secret", id), id]).await?;
        }
        restart = true;
    }
    let mut shown = None;
    if b.get("regen_callback").and_then(Value::as_bool).unwrap_or(false) {
        let ver = apps::load(&st.db, id).await?.key_version;
        let (t, k) = gen_callback_creds();
        st.db.exec("UPDATE apps SET cb_token = ?, cb_aes_key_enc = ? WHERE id = ?", p![t.clone(), st.keys.encrypt(ver, k.as_bytes(), "cb_aes_key", id), id]).await?;
        shown = Some((t, k));
    }
    if restart {
        let now = apps::load(&st.db, id).await?;
        if now.is_long_conn() && now.enabled {
            st.aibot.start(st, id);
        } else {
            st.aibot.stop(st, id).await;
        }
    }
    Ok(shown)
}

// ---------------------------------------------------------------- troubleshooting

fn chk(level: &str, title: &str, detail: impl Into<String>, fix: &str) -> Value {
    json!({"level": level, "title": title, "detail": detail.into(), "fix": fix})
}

fn ago(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s < 90 {
        format!("{s} 秒前")
    } else if s < 5400 {
        format!("{} 分钟前", s / 60)
    } else if s < 172800 {
        format!("{} 小时前", s / 3600)
    } else {
        format!("{} 天前", s / 86400)
    }
}

/// GET /admin/v1/diagnose: one checklist per app, local data only (no WeCom calls), each failing item with a fix.
async fn diagnose(State(st): State<St>, h: HeaderMap) -> R {
    let who = admin(&st, &h).await?;
    let rows = match who.owner_filter() {
        None => st.db.all("SELECT * FROM apps ORDER BY created_at DESC", vec![]).await?,
        Some(o) => st.db.all("SELECT * FROM apps WHERE owner_id = ? ORDER BY created_at DESC", p![o]).await?,
    };
    let now = now_ms();
    let mut out = vec![];
    for r in rows {
        let a = AppRow::from_row(&r);
        let mut c: Vec<Value> = vec![];
        if !a.enabled {
            c.push(chk("bad", "应用已停用", "停用的应用不接收发送请求", "在应用详情里点「启用」"));
        }
        if a.kind == "robot" {
            c.push(chk("ok", "群机器人", "只发不收，没有凭据校验和回调可查", ""));
        } else if !a.is_aibot() {
            if a.status != "active" {
                let fix = a.error_code.as_deref().and_then(crate::errors::lookup).map(|i| i.fix.to_string()).unwrap_or_else(|| "在应用详情里重新校验 Secret".into());
                c.push(chk("bad", "凭据校验未通过", format!("状态 {}，错误码 {}", a.status, a.error_code.clone().unwrap_or_default()), &fix));
            } else {
                c.push(chk("ok", "凭据有效", a.last_verified_at.map(|t| format!("最后校验 {}", ago(now - t))).unwrap_or_default(), ""));
            }
            if a.cb_token.is_none() || a.cb_aes_key_enc.is_none() {
                c.push(chk("info", "未配置接收消息", "没有 Token / EncodingAESKey，收不到用户消息和事件", "需要接收时，在应用详情里填 Token 与 EncodingAESKey，并把回调 URL 填到企业微信「接收消息」"));
            }
        } else if a.is_long_conn() {
            match a.conn_state.as_deref() {
                Some("connected") => c.push(chk("ok", "长连接在线", a.conn_since.map(|t| format!("已连 {}", ago(now - t))).unwrap_or_default(), "")),
                other => c.push(chk("bad", "长连接未连上", format!("状态 {}；{}", other.unwrap_or("未知"), a.last_error.clone().unwrap_or_default()), "核对 BotID 与 Secret；企业微信后台同一个机器人只允许一条长连接，别处在线会把这里顶掉。可点「重连」")),
            }
        } else {
            if a.cb_token.is_none() || a.cb_aes_key_enc.is_none() {
                c.push(chk("bad", "回调凭据缺失", "URL 回调模式需要 Token 与 EncodingAESKey", "在应用详情里填写，再到企业微信机器人页面保存回调 URL"));
            }
            if a.auto_stream {
                c.push(chk("ok", "auto_stream 已开", "每条新消息先回一个流，再由调用方写入；流未结束时 /v1/messages 的回复会直接写进流，流结束后改走 response_url", ""));
            } else {
                c.push(chk("info", "auto_stream 未开", "回调返回空包，客户端要等 response_url 的一次性回复", "想要打字机效果或不丢首包，可开启 auto_stream"));
            }
        }
        if a.is_aibot() {
            let last = st.db.one("SELECT MAX(created_at) AS t FROM inbox WHERE app_id = ?", p![&a.id]).await?.and_then(|r| db::oi(&r, "t"));
            match last {
                Some(t) => c.push(chk("ok", "收到过消息", format!("最近一条 {}", ago(now - t)), "")),
                None => c.push(chk("info", "还没收到过消息", "网关库里没有这个机器人的入站记录", "在企业微信里给机器人发一条消息；URL 回调模式还需确认回调 URL 已保存且校验通过")),
            }
        }
        // sending health, last 24h
        let since = now - 24 * 3600 * 1000;
        let fails = st.db.all("SELECT error_code, errcode, COUNT(*) AS n, MAX(created_at) AS t FROM outbox WHERE app_id = ? AND created_at > ? AND state IN ('failed','dead') GROUP BY error_code, errcode ORDER BY n DESC LIMIT 5", p![&a.id, since]).await?;
        for f in &fails {
            let code = db::os(f, "error_code").unwrap_or_else(|| "UNKNOWN".into());
            let info = crate::errors::lookup(&code);
            let (msg, fix) = info.map(|i| (i.message.to_string(), i.fix.to_string())).unwrap_or((code.clone(), "看消息详情里的 attempt_log".into()));
            let ec = db::oi(f, "errcode").map(|e| format!("，errcode {e}")).unwrap_or_default();
            c.push(chk("bad", &format!("近 24 小时 {} 条发送失败", db::i(f, "n")), format!("{code}{ec}：{msg}（最近 {}）", ago(now - db::i(f, "t"))), &fix));
        }
        let stuck = st.db.one("SELECT COUNT(*) AS n FROM outbox WHERE app_id = ? AND state IN ('queued','sending') AND created_at < ?", p![&a.id, now - 5 * 60 * 1000]).await?.map(|r| db::i(&r, "n")).unwrap_or(0);
        if stuck > 0 {
            c.push(chk("warn", &format!("{stuck} 条消息排队超过 5 分钟"), "通常是限流退避（45009）或上游不可用在重试", "到「消息」看详情里的重试记录；确认不需要就等它放弃"));
        }
        let sent = st.db.one("SELECT COUNT(*) AS n FROM outbox WHERE app_id = ? AND created_at > ? AND state IN ('sent','partial')", p![&a.id, since]).await?.map(|r| db::i(&r, "n")).unwrap_or(0);
        if fails.is_empty() && sent > 0 {
            c.push(chk("ok", "发送正常", format!("近 24 小时送达 {sent} 条，无失败"), ""));
        }
        let dead_in = st.db.one("SELECT COUNT(*) AS n FROM inbox WHERE app_id = ? AND state = 'dead'", p![&a.id]).await?.map(|r| db::i(&r, "n")).unwrap_or(0);
        if dead_in > 0 {
            c.push(chk("warn", &format!("{dead_in} 条回调事件转发失败并放弃"), "事件转发 Webhook 多次不通", "确认 Webhook URL 可访问，然后在「回调事件」里逐条重放"));
        }
        let keys = st.db.one("SELECT COUNT(*) AS n FROM api_keys WHERE app_id = ? AND revoked_at IS NULL", p![&a.id]).await?.map(|r| db::i(&r, "n")).unwrap_or(0);
        if keys == 0 {
            c.push(chk("warn", "没有可用的 API Key", "调用方无法发送", "在应用详情里创建 Key"));
        }
        let worst = if c.iter().any(|x| x["level"] == "bad") { "bad" } else if c.iter().any(|x| x["level"] == "warn") { "warn" } else { "ok" };
        out.push(json!({"id": a.id, "name": a.name, "kind": a.kind, "level": worst, "checks": c}));
    }
    let mut glob = vec![];
    if st.cfg.public_base.starts_with("http://") {
        glob.push(chk("warn", "公开地址不是 https", st.cfg.public_base.clone(), "企业微信回调与网页授权通常要求 https，把 PUBLIC_BASE_URL 设成对外的 https 地址"));
    } else {
        glob.push(chk("ok", "公开地址", st.cfg.public_base.clone(), ""));
    }
    Ok(Json(json!({"apps": out, "global": glob, "at": now})).into_response())
}

#[cfg(test)]
mod ip_tests {
    use super::*;
    #[test]
    fn allowlist() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().ok();
        assert!(ip_allowed("", None));
        assert!(!ip_allowed("1.2.3.4", None));
        assert!(ip_allowed("1.2.3.4", ip("1.2.3.4")));
        assert!(!ip_allowed("1.2.3.4", ip("1.2.3.5")));
        assert!(ip_allowed("10.0.0.0/8, 1.2.3.4", ip("10.9.8.7")));
        assert!(ip_allowed("2001:db8::/32", ip("2001:db8:1::1")));
        assert!(!ip_allowed("10.0.0.0/8", ip("2001:db8::1")));
        assert!(check_allowed_ips("1.2.3.4, 10.0.0.0/8").is_ok());
        assert!(check_allowed_ips("nope").is_err());
    }
}

// ---------------------------------------------------------------- Server酱 / Bark compatibility

/// Merge the query string with a form or JSON body into one map of strings.
fn merged_params(q: &HashMap<String, String>, h: &HeaderMap, body: &[u8]) -> HashMap<String, String> {
    let mut f = q.clone();
    let txt = String::from_utf8_lossy(body);
    if txt.trim_start().starts_with('{') {
        if let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(body) {
            for (k, v) in o {
                match v {
                    Value::String(s) => f.insert(k, s),
                    Value::Null => None,
                    other => f.insert(k, other.to_string()),
                };
            }
        }
    } else if h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|v| v.starts_with("application/x-www-form-urlencoded")).unwrap_or(false) {
        for (a, b) in url::form_urlencoded::parse(body) {
            f.insert(a.to_string(), b.to_string());
        }
    }
    f
}

async fn compat_send(st: &St, h: &HeaderMap, tok: &str, f: &HashMap<String, String>, content: String, urgent: bool) -> Result<String, ApiError> {
    let k = auth_token(st, tok, h).await?;
    let to: Vec<String> = f.get("to").map(|v| v.split([',', '|']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let mut req = SendReq { to, r#type: "markdown".into(), content: Some(content), split: Some(true), urgent: Some(urgent), ..Default::default() };
    req.group = f.get("send_group").cloned();
    let body = serde_json::to_vec(&req).map_err(|e| ApiError::bad(e.to_string(), ""))?;
    let resp = do_send(st, &k.app, Some(&k.key_id), Some(k.rate), h, &HashMap::new(), &body).await?;
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
    Ok(v.get("id").and_then(Value::as_str).unwrap_or("").to_string())
}

/// Server酱: GET|POST /sct/<SendKey>[.send]?title=&desp=&to=  (SendKey = a gateway API key)
async fn sct_send(State(st): State<St>, Path(k): Path<String>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let tok = k.trim_end_matches(".send").to_string();
    let f = merged_params(&q, &h, &body);
    let title = f.get("title").or_else(|| f.get("text")).cloned().unwrap_or_default();
    let desp = f.get("desp").cloned().unwrap_or_default();
    if title.trim().is_empty() {
        return Err(ApiError::bad("title 必填（Server酱 兼容入口）", "例：/sct/<Key>?title=hello&desp=detail"));
    }
    let content = if desp.trim().is_empty() { title } else { format!("**{title}**\n\n{desp}") };
    let id = compat_send(&st, &h, &tok, &f, content, false).await?;
    Ok(Json(json!({"code": 0, "message": "", "data": {"pushid": id, "readkey": "", "error": "SUCCESS", "errno": 0}})).into_response())
}

async fn bark_common(st: &St, h: &HeaderMap, tok: &str, mut f: HashMap<String, String>, segs: Vec<String>) -> R {
    // path form: /:key/:body | /:key/:title/:body | /:key/:title/:subtitle/:body
    match segs.len() {
        1 => {
            f.entry("body".into()).or_insert(segs[0].clone());
        }
        2 => {
            f.entry("title".into()).or_insert(segs[0].clone());
            f.entry("body".into()).or_insert(segs[1].clone());
        }
        3 => {
            f.entry("title".into()).or_insert(segs[0].clone());
            f.entry("subtitle".into()).or_insert(segs[1].clone());
            f.entry("body".into()).or_insert(segs[2].clone());
        }
        _ => {}
    }
    let (title, sub, body, url) = (f.get("title").cloned().unwrap_or_default(), f.get("subtitle").cloned().unwrap_or_default(), f.get("body").or_else(|| f.get("message")).cloned().unwrap_or_default(), f.get("url").cloned().unwrap_or_default());
    if title.is_empty() && sub.is_empty() && body.is_empty() {
        return Err(ApiError::bad("缺少 body / title（Bark 兼容入口）", "例：/bark/<Key>/标题/内容"));
    }
    let mut parts: Vec<String> = vec![];
    if !title.is_empty() {
        parts.push(format!("**{title}**"));
    }
    if !sub.is_empty() {
        parts.push(sub);
    }
    if !body.is_empty() {
        parts.push(body);
    }
    if !url.is_empty() {
        parts.push(url);
    }
    let urgent = matches!(f.get("level").map(String::as_str), Some("critical") | Some("timeSensitive"));
    compat_send(st, h, tok, &f, parts.join("\n\n"), urgent).await?;
    Ok(Json(json!({"code": 200, "message": "success", "timestamp": db::now_ms() / 1000})).into_response())
}

async fn bark_send(State(st): State<St>, Path(p): Path<HashMap<String, String>>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let tok = p.get("k").cloned().unwrap_or_default();
    let segs: Vec<String> = ["a", "b", "c"].iter().filter_map(|n| p.get(*n).cloned()).collect();
    bark_common(&st, &h, &tok, merged_params(&q, &h, &body), segs).await
}

/// Bark POST /push with JSON {device_key, title, body, ...}; device_key = a gateway API key.
async fn bark_push(State(st): State<St>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let f = merged_params(&q, &h, &body);
    let tok = f.get("device_key").cloned().or_else(|| bearer(&h).map(String::from)).ok_or_else(ApiError::unauthorized)?;
    bark_common(&st, &h, &tok, f, vec![]).await
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    #[test]
    fn menu_body_accepts_one_to_three_buttons() {
        for n in 1..=3usize {
            let v = json!({"button": vec![json!({"name":"a","type":"click","key":"k"}); n]});
            assert!(check_menu_body(&v).is_ok(), "{n} buttons must pass");
        }
    }

    #[test]
    fn menu_body_rejects_bad_shapes() {
        assert!(check_menu_body(&json!({})).is_err());
        assert!(check_menu_body(&json!({"button": []})).is_err());
        assert!(check_menu_body(&json!({"button": [1,2,3,4]})).is_err());
        assert!(check_menu_body(&json!({"button": "x"})).is_err());
    }
}

// ---------------------------------------------------------------- 微信客服 (kf)

async fn kf_app(st: &St, h: &HeaderMap, id: &str) -> R<AppRow> {
    let who = admin(st, h).await?;
    let app = apps::load(&st.db, id).await?;
    who.can(&app)?;
    crate::kf::require_kf(&app)?;
    Ok(app)
}

async fn create_kf(st: &St, who: &crate::auth::Principal, b: &AppIn) -> R {
    if b.name.trim().is_empty() || b.corp_id.trim().is_empty() || b.secret.is_empty() {
        return Err(ApiError::bad("name / corp_id / secret 不能为空", "secret 是企业微信后台「微信客服 → API」里的 Secret"));
    }
    if let Some(k) = &b.callback_aes_key {
        check_aes_key(k)?;
    }
    if let Some(u) = &b.event_webhook_url {
        check_hook_url(u, who.owner)?;
    }
    let (gt, gk) = gen_callback_creds();
    let token = b.callback_token.clone().filter(|t| !t.is_empty()).unwrap_or(gt);
    let key = b.callback_aes_key.clone().filter(|k| !k.is_empty()).unwrap_or(gk);
    let hook_secret = match (&b.event_webhook_url, &b.event_webhook_secret) {
        (Some(_), Some(s)) if !s.is_empty() => Some(s.clone()),
        (Some(_), _) => Some(secure::random_hex(24)),
        _ => None,
    };
    let id = secure::new_id("app");
    let ver = st.keys.current();
    let mut status = "unverified";
    if !b.skip_verify {
        let (tok, _) = st.client.gettoken(b.corp_id.trim(), &b.secret).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
        st.client.kf_post("kf/account/list", "kf/account/list", &tok, &json!({"offset": 0, "limit": 1})).await.map_err(|e| apps::wecom_to_api(&e, "kf/account/list"))?;
        status = "active";
    }
    let n = st
        .db
        .exec(
            "INSERT INTO apps (id, name, kind, corp_id, agent_id, secret_enc, key_version, cb_token, cb_aes_key_enc, hook_url, hook_secret_enc, status, enabled, last_verified_at, created_at, owner_id, welcome_text) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![
                id.clone(), b.name.trim(), "kf", b.corp_id.trim(), -1i64,
                st.keys.encrypt(ver, b.secret.as_bytes(), "secret", &id), ver,
                token.clone(), st.keys.encrypt(ver, key.as_bytes(), "cb_aes_key", &id),
                b.event_webhook_url.clone(),
                hook_secret.as_ref().map(|s| st.keys.encrypt(ver, s.as_bytes(), "hook_secret", &id)),
                status, 1i64, if status == "active" { Some(now_ms()) } else { None }, now_ms(), crate::auth::default_owner(st, who).await, b.welcome_text.clone()
            ],
        )
        .await?;
    if n == 0 {
        return Err(ApiError::new(409, "APP_EXISTS", "这个企业已经有微信客服通道了", "用 PATCH 更新它"));
    }
    apps::audit(&st.db, &who.actor(), "app.create", &id).await;
    let mut v = apps::load(&st.db, &id).await?.view(&st.cfg.public_base);
    v["callback_token"] = json!(token);
    v["callback_aes_key"] = json!(key);
    if let (Some(_), Some(s)) = (&b.event_webhook_url, &hook_secret) {
        v["event_webhook_secret"] = json!(s);
    }
    Ok(json_resp(201, v))
}

async fn kf_status(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let app = kf_app(&st, &h, &id).await?;
    Ok(Json(crate::kf::status(&st, &app).await?).into_response())
}
async fn kf_accounts_list(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let app = kf_app(&st, &h, &id).await?;
    Ok(Json(crate::kf::account_list(&st, &app).await?).into_response())
}
async fn kf_accounts_add(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let b: Value = parse(&body)?;
    let r = crate::kf::account_add(&st, &app, b["name"].as_str().unwrap_or(""), b["media_id"].as_str().unwrap_or(""), b["media_ref"].as_str()).await?;
    apps::audit(&st.db, &admin(&st, &h).await?.actor(), "kf.account_add", &id).await;
    Ok(json_resp(201, r))
}
async fn kf_accounts_patch(State(st): State<St>, h: HeaderMap, Path((id, kfid)): Path<(String, String)>, body: axum::body::Bytes) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let b: Value = parse(&body)?;
    Ok(Json(crate::kf::account_update(&st, &app, &kfid, b["name"].as_str(), b["media_id"].as_str()).await?).into_response())
}
async fn kf_accounts_del(State(st): State<St>, h: HeaderMap, Path((id, kfid)): Path<(String, String)>) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let r = crate::kf::account_del(&st, &app, &kfid).await?;
    apps::audit(&st.db, &admin(&st, &h).await?.actor(), "kf.account_del", &id).await;
    Ok(Json(r).into_response())
}
async fn kf_contact_way(State(st): State<St>, h: HeaderMap, Path((id, kfid)): Path<(String, String)>, body: axum::body::Bytes) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let b: Value = if body.is_empty() { json!({}) } else { parse(&body)? };
    Ok(Json(crate::kf::contact_way(&st, &app, &kfid, b["scene"].as_str()).await?).into_response())
}
async fn kf_send_admin(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let b: Value = parse(&body)?;
    Ok(Json(crate::kf::send(&st, &app, &b).await?).into_response())
}
async fn kf_send_caller(State(st): State<St>, h: HeaderMap, body: axum::body::Bytes) -> R {
    let k = auth_key(&st, &h).await?;
    crate::kf::require_kf(&k.app)?;
    let b: Value = parse(&body)?;
    Ok(Json(crate::kf::send(&st, &k.app, &b).await?).into_response())
}
async fn kf_welcome(State(st): State<St>, h: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let b: Value = parse(&body)?;
    let t = b["text"].as_str().unwrap_or("").trim();
    if t.len() > 1024 {
        return Err(ApiError::bad("欢迎语太长（最多 1024 字节）", ""));
    }
    st.db.exec("UPDATE apps SET welcome_text = ? WHERE id = ?", p![if t.is_empty() { None } else { Some(t.to_string()) }, &app.id]).await?;
    Ok(Json(json!({"welcome_text": if t.is_empty() { Value::Null } else { json!(t) }})).into_response())
}
async fn kf_pull_now(State(st): State<St>, h: HeaderMap, Path(id): Path<String>) -> R {
    let app = kf_app(&st, &h, &id).await?;
    let n = crate::kf::pull(&st, &app, None, "").await?;
    Ok(Json(json!({"new_messages": n})).into_response())
}
