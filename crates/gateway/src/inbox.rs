//! Inbound callbacks: verify + decrypt + dedup + store, then deliver to the app's event webhook with
//! HMAC signature and retries. Media messages are fetched from WeCom (valid 3 days) before delivery.

use crate::{
    apps::{self, AppRow},
    db::{self, now_ms},
    errors::ApiError,
    media, p, secure, St,
};
use quick_xml::{events::Event, Reader};
use serde_json::{json, Value};
use sqlx::any::AnyRow;
use std::{collections::BTreeMap, sync::atomic::Ordering, time::Duration};
use wecom_crypto::Crypto;

pub fn parse_xml(xml: &str) -> BTreeMap<String, String> {
    let mut r = Reader::from_str(xml);
    r.config_mut().trim_text(true);
    let mut out = BTreeMap::new();
    let mut depth = 0;
    let mut cur: Option<String> = None;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth == 2 {
                    cur = Some(String::from_utf8_lossy(e.name().as_ref()).to_string());
                }
            }
            Ok(Event::End(_)) => {
                if depth == 2 {
                    cur = None;
                }
                depth -= 1;
            }
            Ok(Event::Text(t)) => {
                if let (Some(k), Ok(v)) = (&cur, t.unescape()) {
                    out.entry(k.clone()).or_insert_with(String::new).push_str(&v);
                }
            }
            Ok(Event::CData(c)) => {
                if let Some(k) = &cur {
                    out.entry(k.clone()).or_insert_with(String::new).push_str(&String::from_utf8_lossy(&c));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

pub struct CbQuery {
    pub msg_signature: String,
    pub timestamp: String,
    pub nonce: String,
    pub echostr: Option<String>,
}

fn crypto_for(st: &St, app: &AppRow) -> Result<Crypto, ApiError> {
    let (Some(token), Some(key)) = (app.cb_token.as_deref(), app.cb_aes_key(st)) else {
        return Err(ApiError::new(409, "CALLBACK_NOT_CONFIGURED", "该应用还没配置回调 Token / EncodingAESKey", "PATCH /admin/v1/apps/{id} 设置 callback_token 和 callback_aes_key"));
    };
    Crypto::new(token, &key, &app.corp_id).map_err(|_| ApiError::new(409, "CALLBACK_NOT_CONFIGURED", "EncodingAESKey 格式不对（43 位）", "在企业微信后台重新复制 EncodingAESKey"))
}

/// Reject callbacks whose timestamp is far from now (±10 min): catches replayed signed payloads.
pub fn check_ts_window(ts: &str) -> Result<(), ApiError> {
    let t: i64 = ts.parse().unwrap_or(-1);
    if t <= 0 || (t - now_ms() / 1000).abs() > 600 {
        return Err(ApiError::new(403, "BAD_TIMESTAMP", "回调时间戳超出允许窗口（±10 分钟）", ""));
    }
    Ok(())
}

async fn app_for_cb(st: &St, id: &str) -> Result<AppRow, ApiError> {
    let app = apps::load(&st.db, id).await?;
    if !app.enabled {
        return Err(ApiError::not_found("应用"));
    }
    Ok(app)
}

/// GET /cb/{app}: URL verification. Returns the plaintext echostr.
pub async fn verify_url(st: &St, app_id: &str, q: &CbQuery) -> Result<String, ApiError> {
    let app = app_for_cb(st, app_id).await?;
    let c = crypto_for(st, &app)?;
    let echo = q.echostr.as_deref().unwrap_or("");
    c.verify(&q.msg_signature, &q.timestamp, &q.nonce, echo).map_err(|_| {
        tracing::warn!(app_id = %app.id, "callback verify: bad signature");
        ApiError::new(403, "BAD_SIGNATURE", "签名校验失败", "检查回调 Token 是否与企业微信后台一致")
    })?;
    check_ts_window(&q.timestamp)?;
    let plain = c.decrypt(echo).map_err(|e| ApiError::new(403, "BAD_CIPHERTEXT", format!("解密失败: {e}"), "检查 EncodingAESKey 是否与企业微信后台一致"))?;
    Ok(String::from_utf8_lossy(&plain).to_string())
}

/// POST /cb/{app}: store the event, return quickly (WeCom retries if no answer within 5 seconds).
pub async fn receive(st: &St, app_id: &str, q: &CbQuery, body: &str) -> Result<(), ApiError> {
    let app = app_for_cb(st, app_id).await?;
    let c = crypto_for(st, &app)?;
    let outer = parse_xml(body);
    let enc = outer.get("Encrypt").ok_or_else(|| ApiError::bad("缺少 Encrypt 字段", ""))?;
    c.verify(&q.msg_signature, &q.timestamp, &q.nonce, enc).map_err(|_| {
        tracing::warn!(app_id = %app.id, "callback: bad signature");
        ApiError::new(403, "BAD_SIGNATURE", "签名校验失败", "")
    })?;
    check_ts_window(&q.timestamp)?;
    let plain = c.decrypt(enc).map_err(|e| {
        tracing::warn!(app_id = %app.id, "callback: decrypt failed");
        ApiError::new(403, "BAD_CIPHERTEXT", format!("解密失败: {e}"), "")
    })?;
    let raw = String::from_utf8_lossy(&plain).to_string();
    let f = parse_xml(&raw);
    if crate::kf::is_kf(&app) {
        return crate::kf::on_callback(st, &app, &f).await;
    }
    let get = |k: &str| f.get(k).cloned().unwrap_or_default();
    let msg_type = get("MsgType");
    let dedup = if !get("MsgId").is_empty() {
        format!("m:{}", get("MsgId"))
    } else {
        format!("e:{}:{}:{}:{}:{}", get("FromUserName"), get("CreateTime"), get("Event"), get("EventKey"), get("TaskId"))
    };
    let id = secure::new_id("evt");
    let content = match msg_type.as_str() {
        "text" => Some(get("Content")),
        _ => None,
    };
    let event = json!({
        "event_id": id, "app_id": app.id, "msg_type": msg_type, "event": f.get("Event"),
        "from_user": get("FromUserName"), "create_time": get("CreateTime").parse::<i64>().ok(),
        "msg_id": f.get("MsgId"), "agent_id": get("AgentID").parse::<i64>().ok(),
        "content": content, "fields": f,
    });
    let now = now_ms();
    let n = st
        .db
        .exec(
            "INSERT INTO inbox (id, app_id, dedup_key, msg_type, from_user, raw_xml, event_json, state, next_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![id, &app.id, dedup, msg_type.clone(), get("FromUserName"), raw, event.to_string(), "pending", now, now],
        )
        .await?;
    if n > 0 {
        st.metrics.inbound.fetch_add(1, Ordering::Relaxed);
    }
    tracing::info!(app_id = %app.id, msg_type = %msg_type, is_new = n > 0, "callback inbound");
    Ok(())
}

// ---------------------------------------------------------------- delivery

pub async fn reap_expired(st: &St) -> anyhow::Result<u64> {
    // Smart robot media that never finished downloading is released without it (the link lives ~5 minutes).
    db::note(st.db.exec("UPDATE inbox SET state = 'pending', last_error = 'media fetch timed out' WHERE state = 'fetching' AND created_at < ?", p![now_ms() - 120_000]).await, "UPDATE inbox SET state = 'pending', last_error = 'media fetc");
    st.db.exec("UPDATE inbox SET state = 'pending', lease_until = NULL WHERE state = 'delivering' AND lease_until < ?", p![now_ms()]).await
}

async fn claim(st: &St) -> anyhow::Result<Option<AnyRow>> {
    let sql = format!(
        "UPDATE inbox SET state = 'delivering', attempts = attempts + 1, lease_until = ? WHERE id = (SELECT id FROM inbox WHERE state = 'pending' AND next_at <= ? ORDER BY next_at LIMIT 1{}) AND state = 'pending' RETURNING *",
        st.db.skip_locked()
    );
    let now = now_ms();
    st.db.one(&sql, p![now + st.cfg.lease_secs * 1000, now]).await
}

async fn fail(st: &St, id: &str, attempts: i64, err: String) {
    if attempts >= st.cfg.hook_max_attempts {
        db::note(st.db.exec("UPDATE inbox SET state = 'dead', lease_until = NULL, last_error = ? WHERE id = ?", p![err, id]).await, "UPDATE inbox SET state = 'dead', lease_until = NULL, last_er");
        st.metrics.hook_dead.fetch_add(1, Ordering::Relaxed);
    } else {
        let d = st.cfg.hook_backoff[((attempts - 1).max(0) as usize).min(st.cfg.hook_backoff.len() - 1)];
        db::note(st.db.exec("UPDATE inbox SET state = 'pending', lease_until = NULL, next_at = ?, last_error = ? WHERE id = ?", p![now_ms() + crate::outbox::jitter_ms(d * 1000), err, id]).await, "UPDATE inbox SET state = 'pending', lease_until = NULL, next");
    }
}

async fn fetch_media(st: &St, app: &AppRow, event: &Value) -> Result<Option<String>, String> {
    let f = &event["fields"];
    let Some(wid) = f.get("MediaId").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return Ok(None) };
    let kind = match event["msg_type"].as_str().unwrap_or("") {
        "image" => "image",
        "voice" => "voice",
        "video" => "video",
        _ => "file",
    };
    let mut token = apps::token(st, app).await.map_err(|e| e.to_string())?;
    let mut res = st.client.media_get(&token, wid).await;
    if let Err(wecom_client::ClientError::Wecom(e)) = &res {
        if e.errcode == 40014 || e.errcode == 42001 {
            apps::invalidate(st, app, &token).await;
            token = apps::token(st, app).await.map_err(|e| e.to_string())?;
            res = st.client.media_get(&token, wid).await;
        }
    }
    let d = res.map_err(|e| e.to_string())?;
    let default_name = match kind {
        "image" => "image.jpg",
        "voice" => "voice.amr",
        "video" => "video.mp4",
        _ => "file",
    };
    let name = d.filename.clone().or_else(|| f.get("FileName").and_then(Value::as_str).map(String::from)).unwrap_or_else(|| default_name.into());
    let id = media::save(st, &app.id, "down", kind, Some(&name), d.content_type.as_deref(), &d.bytes, Some(wid)).await.map_err(|e| e.to_string())?;
    Ok(Some(id))
}

async fn process(st: &St, row: AnyRow) {
    let id = db::s(&row, "id");
    let attempts = db::i(&row, "attempts");
    let app = match apps::load(&st.db, &db::s(&row, "app_id")).await {
        Ok(a) => a,
        Err(_) => return fail(st, &id, attempts, "app gone".into()).await,
    };
    let mut event: Value = serde_json::from_str(&db::s(&row, "event_json")).unwrap_or(Value::Null);
    let mut media_id = db::os(&row, "media_id");
    if media_id.is_none() {
        match fetch_media(st, &app, &event).await {
            Ok(Some(m)) => {
                db::note(st.db.exec("UPDATE inbox SET media_id = ? WHERE id = ?", p![&m, &id]).await, "UPDATE inbox SET media_id = ? WHERE id = ?");
                media_id = Some(m);
            }
            Ok(None) => {}
            Err(e) => return fail(st, &id, attempts, format!("media fetch: {e}")).await,
        }
    }
    if let Some(mid) = &media_id {
        if let Ok(m) = media::get(st, &app.id, mid).await {
            let mut v = media::view(&m);
            v["download_url"] = json!(format!("/v1/media/{mid}"));
            event["media"] = v;
        }
    }
    let Some(url) = app.hook_url.clone() else {
        // Pull mode: nothing to push to. Keep it for GET /v1/events.
        db::note(st.db.exec("UPDATE inbox SET state = 'stored', lease_until = NULL WHERE id = ?", p![&id]).await, "UPDATE inbox SET state = 'stored', lease_until = NULL WHERE ");
        return;
    };
    let body = event.to_string();
    let ts = (now_ms() / 1000).to_string();
    let (http, purl) = match crate::safenet::pinned_client(&url).await {
        Ok(x) => x,
        Err(e) => { fail(st, &id, attempts, format!("webhook: {e}")).await; return; }
    };
    let mut req = http.post(purl).header("content-type", "application/json").header("x-wecom-gateway-event", &id);
    if let Some(secret) = app.hook_secret(st) {
        let sig = secure::hmac_sha256_hex(secret.as_bytes(), format!("{ts}.{body}").as_bytes());
        req = req.header("x-wecom-gateway-signature", format!("t={ts},v1={sig}"));
    }
    match req.body(body).send().await {
        Ok(r) if r.status().is_success() => {
            db::note(st.db.exec("UPDATE inbox SET state = 'delivered', lease_until = NULL, last_error = NULL WHERE id = ?", p![&id]).await, "UPDATE inbox SET state = 'delivered', lease_until = NULL, la");
            st.metrics.hook_delivered.fetch_add(1, Ordering::Relaxed);
        }
        Ok(r) => fail(st, &id, attempts, format!("webhook HTTP {}", r.status().as_u16())).await,
        Err(e) => fail(st, &id, attempts, format!("webhook: {}", e.without_url())).await,
    }
}

/// A reply the event webhook returned in its response body, valid as a WeCom passive reply.
pub fn passive_reply_of(body: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    let t = v.get("msgtype")?.as_str()?.to_string();
    let t = t.as_str();
    let ok = match t {
        "text" => v.pointer("/text/content").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false),
        "markdown" => v.pointer("/markdown/content").and_then(Value::as_str).map(|s| !s.is_empty()).unwrap_or(false),
        "stream" => v.pointer("/stream/id").is_some() || v.pointer("/stream/content").is_some(),
        "template_card" | "stream_with_template_card" => true,
        _ => false,
    };
    if !ok {
        return None;
    }
    // stream replies need an id and a finish flag; fill them for a one-shot answer
    let mut v = v;
    if t == "stream" {
        if v.pointer("/stream/id").is_none() {
            v["stream"]["id"] = json!(secure::random_hex(8));
        }
        if v.pointer("/stream/finish").is_none() {
            v["stream"]["finish"] = json!(true);
        }
    }
    Some(v)
}

/// Try to deliver one stored event to the app's webhook right now and use its response body as the passive reply.
/// Claims the row first so the background worker cannot deliver it twice. Any failure leaves the normal retry path
/// in charge (the event is rescheduled), and the caller falls back to its usual answer. Text events only.
pub async fn deliver_sync(st: &St, app: &AppRow, inbox_id: &str, wait: Duration) -> Result<Option<Value>, String> {
    let Some(url) = app.hook_url.clone() else { return Ok(None) };
    let now = now_ms();
    let n = st
        .db
        .exec("UPDATE inbox SET state = 'delivering', attempts = attempts + 1, lease_until = ? WHERE id = ? AND state = 'pending'", p![now + st.cfg.lease_secs * 1000, inbox_id])
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    let Some(row) = st.db.one("SELECT * FROM inbox WHERE id = ?", p![inbox_id]).await.map_err(|e| e.to_string())? else { return Ok(None) };
    let attempts = db::i(&row, "attempts");
    let event: Value = serde_json::from_str(&db::s(&row, "event_json")).unwrap_or(Value::Null);
    if event["fields"].get("MediaId").is_some() || event["media"].is_object() {
        // media needs the worker's download step first
        db::note(st.db.exec("UPDATE inbox SET state = 'pending', attempts = attempts - 1, lease_until = NULL WHERE id = ?", p![inbox_id]).await, "UPDATE inbox SET state = 'pending', attempts = attempts - 1,");
        return Ok(None);
    }
    let body = event.to_string();
    let ts = (now_ms() / 1000).to_string();
    let (http, purl) = match crate::safenet::pinned_client(&url).await {
        Ok(x) => x,
        Err(e) => { let m = format!("webhook: {e}"); fail(st, inbox_id, attempts, m.clone()).await; return Err(m); }
    };
    let mut req = http.post(purl).timeout(wait).header("content-type", "application/json").header("x-wecom-gateway-event", inbox_id).header("x-wecom-gateway-sync", "1");
    if let Some(secret) = app.hook_secret(st) {
        let sig = secure::hmac_sha256_hex(secret.as_bytes(), format!("{ts}.{body}").as_bytes());
        req = req.header("x-wecom-gateway-signature", format!("t={ts},v1={sig}"));
    }
    match req.body(body).send().await {
        Ok(r) if r.status().is_success() => {
            let text = r.text().await.unwrap_or_default();
            db::note(st.db.exec("UPDATE inbox SET state = 'delivered', lease_until = NULL, last_error = NULL WHERE id = ?", p![inbox_id]).await, "UPDATE inbox SET state = 'delivered', lease_until = NULL, la");
            st.metrics.hook_delivered.fetch_add(1, Ordering::Relaxed);
            Ok(passive_reply_of(&text))
        }
        Ok(r) => {
            let m = format!("webhook HTTP {}", r.status().as_u16());
            fail(st, inbox_id, attempts, m.clone()).await;
            Err(m)
        }
        Err(e) => {
            let m = if e.is_timeout() { format!("webhook 超过 {} 秒没有响应", wait.as_secs()) } else { format!("webhook: {}", e.without_url()) };
            fail(st, inbox_id, attempts, m.clone()).await;
            Err(m)
        }
    }
}

pub async fn run_once(st: &St) -> bool {
    match claim(st).await {
        Ok(Some(r)) => {
            process(st, r).await;
            true
        }
        Ok(None) => false,
        Err(e) => {
            tracing::error!("inbox claim: {e}");
            false
        }
    }
}

pub async fn worker_loop(st: St) {
    loop {
        if !run_once(&st).await {
            tokio::time::sleep(Duration::from_millis(st.cfg.poll_ms)).await;
        }
    }
}

pub fn view(r: &AnyRow) -> Value {
    let mut e: Value = serde_json::from_str(&db::s(r, "event_json")).unwrap_or(Value::Null);
    e["id"] = json!(db::s(r, "id"));
    e["state"] = json!(db::s(r, "state"));
    e["attempts"] = json!(db::i(r, "attempts"));
    e["last_error"] = json!(db::os(r, "last_error"));
    e["media_id"] = json!(db::os(r, "media_id"));
    e["received_at"] = json!(db::i(r, "created_at"));
    e
}
