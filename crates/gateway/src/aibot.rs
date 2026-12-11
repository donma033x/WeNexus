//! WeCom smart robot (智能机器人): long connection (WebSocket) and URL callback modes.
//!
//! * long_conn: one supervisor task per enabled app keeps `wss://openws.work.weixin.qq.com` subscribed, answers
//!   heartbeats, reconnects with backoff, and turns inbound callbacks into inbox rows. Outbound commands go through
//!   the outbox worker (`send`) or straight through `call` for streaming.
//! * url_cb: `/cb/aibot/{app_id}` verifies and decrypts JSON callbacks (receiveid is empty), stores them like any
//!   other inbound event, and can answer passively (welcome text, open stream, stream polling).
//!
//! Inbound events share the inbox table with self-built apps. `raw_xml` holds the raw JSON text for aibot rows.

use crate::{
    apps::{self, AppRow},
    db::{self, now_ms},
    errors::{self, ApiError},
    inbox::CbQuery,
    media, p, secure,
    outbox::{SendErr, SendReq},
    St,
};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use md5::{Digest, Md5};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    sync::{atomic::Ordering, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use wecom_crypto::Crypto;

pub const LONG_CTX_MS: i64 = 24 * 3600 * 1000;
pub const URL_CTX_MS: i64 = 3600 * 1000;
pub const LONG_STREAM_MS: i64 = 10 * 60 * 1000;
pub const URL_STREAM_MS: i64 = 6 * 60 * 1000;
pub const STREAM_MAX_BYTES: usize = 20480;
/// Auto-finish this long before the hard timeout, so the final content reaches WeCom before its own patience runs out.
pub const STREAM_AUTOFINISH_MS: i64 = 20_000;
pub const CHAT_PER_MIN: usize = 30;
pub const CHAT_PER_HOUR: usize = 1000;
const CHUNK: usize = 512 * 1024;

// ---------------------------------------------------------------- hub (long connection registry)

pub struct Cmd {
    pub cmd: String,
    pub req_id: String,
    pub body: Value,
    pub resp: oneshot::Sender<Result<Value, String>>,
}

#[derive(Default)]
struct HubInner {
    conns: HashMap<String, mpsc::Sender<Cmd>>,
    tasks: HashMap<String, tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
pub struct Hub {
    inner: Mutex<HubInner>,
}

impl Hub {
    fn sender(&self, id: &str) -> Option<mpsc::Sender<Cmd>> {
        self.inner.lock().unwrap().conns.get(id).cloned()
    }
    fn set_conn(&self, id: &str, tx: mpsc::Sender<Cmd>) {
        self.inner.lock().unwrap().conns.insert(id.to_string(), tx);
    }
    fn clear_conn(&self, id: &str) {
        self.inner.lock().unwrap().conns.remove(id);
    }
    pub fn is_running(&self, id: &str) -> bool {
        self.inner.lock().unwrap().tasks.get(id).map(|t| !t.is_finished()).unwrap_or(false)
    }
    /// (Re)start the supervisor for one app. Any previous one is aborted first.
    pub fn start(&self, st: &St, id: &str) {
        let mut g = self.inner.lock().unwrap();
        if let Some(t) = g.tasks.remove(id) {
            t.abort();
        }
        g.conns.remove(id);
        let h = tokio::spawn(supervise(st.clone(), id.to_string()));
        g.tasks.insert(id.to_string(), h);
    }
    pub async fn stop(&self, st: &St, id: &str) {
        {
            let mut g = self.inner.lock().unwrap();
            if let Some(t) = g.tasks.remove(id) {
                t.abort();
            }
            g.conns.remove(id);
        }
        set_state(st, id, "stopped", None, false).await;
    }
}

pub async fn start_all(st: St) {
    let rows = st.db.all("SELECT id FROM apps WHERE kind = 'aibot' AND aibot_mode = 'long_conn' AND enabled = 1", vec![]).await.unwrap_or_default();
    for r in rows {
        st.aibot.start(&st, &db::s(&r, "id"));
    }
}

async fn set_state(st: &St, id: &str, state: &str, err: Option<&str>, connected: bool) {
    let now = now_ms();
    let _ = if connected {
        st.db.exec("UPDATE apps SET conn_state = ?, conn_since = ?, last_ping_at = ?, last_error = NULL WHERE id = ?", p![state, now, now, id]).await
    } else if let Some(e) = err {
        st.db.exec("UPDATE apps SET conn_state = ?, last_error = ? WHERE id = ?", p![state, e, id]).await
    } else {
        st.db.exec("UPDATE apps SET conn_state = ? WHERE id = ?", p![state, id]).await
    };
}

fn req_id() -> String {
    format!("gw-{}", secure::random_hex(8))
}

enum End {
    AuthFailed(String),
    Kicked,
    Closed { was_connected: bool, reason: String },
}

async fn supervise(st: St, app_id: String) {
    let mut backoff_i = 0usize;
    let mut kicks = 0u32;
    loop {
        let app = match apps::load(&st.db, &app_id).await {
            Ok(a) if a.enabled && a.is_long_conn() => a,
            _ => {
                st.aibot.clear_conn(&app_id);
                set_state(&st, &app_id, "stopped", None, false).await;
                return;
            }
        };
        let bot_id = app.bot_id.clone().unwrap_or_default();
        let secret = app.secret(&st).unwrap_or_default();
        set_state(&st, &app_id, "connecting", None, false).await;
        let end = session(&st, &app, &bot_id, &secret).await;
        st.aibot.clear_conn(&app_id);
        match end {
            End::AuthFailed(msg) => {
                set_state(&st, &app_id, "auth_failed", Some(&msg), false).await;
                // The subscription is rate-protected by WeCom: never hammer it.
                tokio::time::sleep(Duration::from_secs(st.cfg.aibot_auth_backoff_secs)).await;
            }
            End::Kicked => {
                kicks += 1;
                if kicks >= st.cfg.aibot_max_kicks {
                    set_state(&st, &app_id, "kicked", Some("该机器人在别处也有连接，被连续踢下线，网关已停止重连。关掉另一处连接后在控制台点「重连」"), false).await;
                    return;
                }
                set_state(&st, &app_id, "kicked", Some("该机器人在别处建立了新连接，本连接被踢下线；稍后自动重连"), false).await;
                // Reconnecting immediately would start a kick war with the other holder.
                tokio::time::sleep(Duration::from_secs(st.cfg.aibot_kicked_wait_secs)).await;
            }
            End::Closed { was_connected, reason } => {
                if was_connected {
                    backoff_i = 0;
                    kicks = 0;
                }
                set_state(&st, &app_id, "connecting", Some(&reason), false).await;
                let d = st.cfg.aibot_reconnect[backoff_i.min(st.cfg.aibot_reconnect.len() - 1)];
                backoff_i += 1;
                tokio::time::sleep(Duration::from_secs(d)).await;
            }
        }
    }
}

fn frame_req_id(v: &Value) -> Option<&str> {
    v.get("headers").and_then(|h| h.get("req_id")).and_then(Value::as_str)
}

async fn session(st: &St, app: &AppRow, bot_id: &str, secret: &str) -> End {
    let closed = |m: &str| End::Closed { was_connected: false, reason: m.to_string() };
    let ws = match tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(st.cfg.aibot_ws_url.as_str())).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => return closed(&format!("连接失败: {e}")),
        Err(_) => return closed("连接超时"),
    };
    let (mut tx, mut rx) = ws.split();
    // Subscribe exactly once per connection.
    let sub = req_id();
    let frame = json!({"cmd": "aibot_subscribe", "headers": {"req_id": sub}, "body": {"bot_id": bot_id, "secret": secret}});
    if tx.send(Message::Text(frame.to_string())).await.is_err() {
        return closed("发送订阅失败");
    }
    let deadline = Instant::now() + Duration::from_secs(st.cfg.aibot_resp_timeout_secs.max(3));
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, rx.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => {
                let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                if frame_req_id(&v) == Some(sub.as_str()) {
                    let code = v.get("errcode").and_then(Value::as_i64).unwrap_or(-1);
                    if code == 0 {
                        break;
                    }
                    let msg = v.get("errmsg").and_then(Value::as_str).unwrap_or("");
                    return End::AuthFailed(format!("errcode {code}: {msg}"));
                }
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(e))) => return closed(&format!("订阅时连接出错: {e}")),
            Ok(None) => return closed("订阅时连接被对端关闭"),
            Err(_) => return closed("订阅响应超时"),
        }
    }
    set_state(st, &app.id, "connected", None, true).await;
    let (ctx_tx, mut ctx_rx) = mpsc::channel::<Cmd>(64);
    st.aibot.set_conn(&app.id, ctx_tx);
    tracing::info!(app_id = %app.id, "smart robot connected");

    let mut pending: HashMap<String, VecDeque<(oneshot::Sender<Result<Value, String>>, Instant)>> = HashMap::new();
    let period = Duration::from_secs(st.cfg.aibot_ping_secs.max(1));
    let mut ping_iv = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut ping_pending: Option<String> = None;
    let mut missed = 0u32;
    let resp_to = Duration::from_secs(st.cfg.aibot_resp_timeout_secs);
    let end = loop {
        tokio::select! {
            m = rx.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    match v.get("cmd").and_then(Value::as_str) {
                        Some("aibot_msg_callback") => {
                            let (st2, app2) = (st.clone(), app.clone());
                            tokio::spawn(async move { on_long_conn_callback(&st2, &app2, &t, &v).await });
                        }
                        Some("aibot_event_callback") => {
                            if v.pointer("/body/event/eventtype").and_then(Value::as_str) == Some("disconnected_event") {
                                break End::Kicked;
                            }
                            let (st2, app2) = (st.clone(), app.clone());
                            tokio::spawn(async move { on_long_conn_callback(&st2, &app2, &t, &v).await });
                        }
                        _ => {
                            let Some(rid) = frame_req_id(&v).map(String::from) else { continue };
                            if ping_pending.as_deref() == Some(rid.as_str()) {
                                ping_pending = None;
                                missed = 0;
                                db::note(st.db.exec("UPDATE apps SET last_ping_at = ? WHERE id = ?", p![now_ms(), &app.id]).await, "UPDATE apps SET last_ping_at = ? WHERE id = ?");
                            } else if let Some(q) = pending.get_mut(&rid) {
                                if let Some((resp, _)) = q.pop_front() {
                                    let _ = resp.send(Ok(v));
                                }
                                if q.is_empty() {
                                    pending.remove(&rid);
                                }
                            }
                        }
                    }
                }
                Some(Ok(Message::Ping(d))) => { let _ = tx.send(Message::Pong(d)).await; }
                Some(Ok(Message::Close(_))) | None => break End::Closed { was_connected: true, reason: "连接被对端关闭".into() },
                Some(Ok(_)) => {}
                Some(Err(e)) => break End::Closed { was_connected: true, reason: format!("连接出错: {e}") },
            },
            Some(cmd) = ctx_rx.recv() => {
                let frame = json!({"cmd": cmd.cmd, "headers": {"req_id": cmd.req_id}, "body": cmd.body});
                if tx.send(Message::Text(frame.to_string())).await.is_err() {
                    let _ = cmd.resp.send(Err("发送失败，连接已断开".into()));
                    break End::Closed { was_connected: true, reason: "发送失败".into() };
                }
                pending.entry(cmd.req_id).or_default().push_back((cmd.resp, Instant::now()));
            }
            _ = ping_iv.tick() => {
                if ping_pending.is_some() {
                    missed += 1;
                    if missed >= 2 {
                        break End::Closed { was_connected: true, reason: "心跳连续 2 次无响应".into() };
                    }
                }
                let id = req_id();
                if tx.send(Message::Text(json!({"cmd": "ping", "headers": {"req_id": id}}).to_string())).await.is_err() {
                    break End::Closed { was_connected: true, reason: "心跳发送失败".into() };
                }
                ping_pending = Some(id);
            }
            _ = tick.tick() => {
                let now = Instant::now();
                pending.retain(|_, q| {
                    while q.front().map(|(_, t)| now.duration_since(*t) > resp_to).unwrap_or(false) {
                        if let Some((resp, _)) = q.pop_front() {
                            let _ = resp.send(Err("等待企业微信响应超时".into()));
                        }
                    }
                    !q.is_empty()
                });
            }
        }
    };
    for (_, q) in pending.drain() {
        for (resp, _) in q {
            let _ = resp.send(Err("连接已断开".into()));
        }
    }
    let _ = tx.close().await;
    end
}

/// Send one command over the app's live connection and wait for its response frame.
pub async fn call(st: &St, app_id: &str, cmd: &str, rid: Option<String>, body: Value) -> Result<Value, SendErr> {
    let Some(tx) = st.aibot.sender(app_id) else {
        return Err(SendErr::Retry("AIBOT_NOT_CONNECTED", "长连接当前未连上".into()));
    };
    let (resp, rx) = oneshot::channel();
    let c = Cmd { cmd: cmd.to_string(), req_id: rid.unwrap_or_else(req_id), body, resp };
    tx.send(c).await.map_err(|_| SendErr::Retry("AIBOT_NOT_CONNECTED", "长连接刚刚断开".into()))?;
    match tokio::time::timeout(Duration::from_secs(st.cfg.aibot_resp_timeout_secs + 2), rx).await {
        Ok(Ok(Ok(v))) => {
            let code = v.get("errcode").and_then(Value::as_i64).unwrap_or(0);
            if code == 0 {
                Ok(v)
            } else {
                Err(SendErr::Local("AIBOT_UPSTREAM", format!("errcode {code}: {}", v.get("errmsg").and_then(Value::as_str).unwrap_or(""))))
            }
        }
        Ok(Ok(Err(e))) => Err(SendErr::Retry("AIBOT_NOT_CONNECTED", e)),
        _ => Err(SendErr::Retry("AIBOT_NOT_CONNECTED", "等待企业微信响应超时".into())),
    }
}

// ---------------------------------------------------------------- inbound (both modes)

pub struct Stored {
    pub event_id: String,
    pub ctx_id: String,
    pub is_new: bool,
    pub msg_type: String,
    pub eventtype: Option<String>,
}

fn text_of(body: &Value) -> Option<String> {
    match body.get("msgtype").and_then(Value::as_str).unwrap_or("") {
        "text" => body.pointer("/text/content").and_then(Value::as_str).map(String::from),
        "voice" => body.pointer("/voice/content").and_then(Value::as_str).map(String::from),
        "mixed" => {
            let parts: Vec<&str> = body.pointer("/mixed/msg_item").and_then(Value::as_array).map(|a| a.iter().filter_map(|i| i.pointer("/text/content").and_then(Value::as_str)).collect()).unwrap_or_default();
            if parts.is_empty() { None } else { Some(parts.join("\n")) }
        }
        _ => None,
    }
}

/// (kind, url, aeskey) of the downloadable media in a message, if any. For `mixed` the first image is used.
fn media_of(body: &Value) -> Option<(&'static str, String, Option<String>)> {
    let one = |kind: &'static str, v: &Value| v.get("url").and_then(Value::as_str).filter(|u| !u.is_empty()).map(|u| (kind, u.to_string(), v.get("aeskey").and_then(Value::as_str).map(String::from)));
    match body.get("msgtype").and_then(Value::as_str).unwrap_or("") {
        "image" => one("image", body.get("image")?),
        "file" => one("file", body.get("file")?),
        "video" => one("video", body.get("video")?),
        "mixed" => body.pointer("/mixed/msg_item")?.as_array()?.iter().find(|i| i.get("msgtype").and_then(Value::as_str) == Some("image")).and_then(|i| one("image", i.get("image")?)),
        _ => None,
    }
}

pub async fn store_inbound(st: &St, app: &AppRow, raw: &str, body: &Value, rid: Option<&str>, response_url: Option<String>) -> Result<Stored, ApiError> {
    let s = |p: &str| body.pointer(p).and_then(Value::as_str).unwrap_or("").to_string();
    let aibotid = { let a = s("/aibotid"); if a.is_empty() { app.bot_id.clone().unwrap_or_default() } else { a } };
    let msg_type = { let t = s("/msgtype"); if t.is_empty() { "event".into() } else { t } };
    let eventtype = body.pointer("/event/eventtype").and_then(Value::as_str).map(String::from);
    let from_user = s("/from/userid");
    let create_time = body.get("create_time").and_then(Value::as_i64);
    let msgid = {
        let m = s("/msgid");
        if !m.is_empty() {
            m
        } else {
            let h = secure::sha256_hex(format!("{from_user}|{create_time:?}|{eventtype:?}|{}|{}", s("/event/template_card_event/task_id"), s("/event/template_card_event/event_key")).as_bytes());
            format!("ev-{}", &h[..24])
        }
    };
    let dedup = format!("aibot:{aibotid}:{msgid}");
    let chat_type = { let c = s("/chattype"); if c.is_empty() { "single".to_string() } else { c } };
    let chat_id = { let c = s("/chatid"); if c.is_empty() { from_user.clone() } else { c } };
    let id = secure::new_id("evt");
    let media = media_of(body);
    let mut fields = json!({
        "chat_id": chat_id, "chat_type": chat_type, "aibot_id": aibotid, "userid_encrypted": "unknown",
        "quote": body.get("quote"), "compat_source": body.pointer("/compat_info/source"),
        "event_detail": body.get("event"),
        "task_id": body.pointer("/event/template_card_event/task_id"), "event_key": body.pointer("/event/template_card_event/event_key"),
        "feedback_id": body.pointer("/event/feedback_event/id"),
    });
    if let Some(u) = &response_url {
        fields["response_url"] = json!(u);
    }
    let event = json!({
        "event_id": id, "app_id": app.id, "app_kind": "aibot", "aibot_mode": app.aibot_mode,
        "msg_type": msg_type, "event": eventtype, "from_user": from_user, "create_time": create_time,
        "msg_id": msgid, "agent_id": Value::Null, "content": text_of(body), "fields": fields,
    });
    let now = now_ms();
    let state = if media.is_some() { "fetching" } else { "pending" };
    // A sync_reply app gets a short head start for the in-request delivery, so the background worker does not race it.
    let next_at = if app.sync_reply && app.hook_url.is_some() { now + 5000 } else { now };
    let n = st
        .db
        .exec(
            "INSERT INTO inbox (id, app_id, dedup_key, msg_type, from_user, raw_xml, event_json, state, next_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![id.clone(), &app.id, &dedup, &msg_type, &from_user, raw, event.to_string(), state, next_at, now],
        )
        .await?;
    if n == 0 {
        // Duplicate callback (WeCom retries and msgid repeats): point at the stored event.
        let r = st.db.one("SELECT id FROM inbox WHERE app_id = ? AND dedup_key = ?", p![&app.id, &dedup]).await?;
        let eid = r.map(|r| db::s(&r, "id")).unwrap_or(id);
        let c = st.db.one("SELECT id FROM aibot_ctx WHERE app_id = ? AND msgid = ?", p![&app.id, &msgid]).await?;
        return Ok(Stored { event_id: eid, ctx_id: c.map(|r| db::s(&r, "id")).unwrap_or_default(), is_new: false, msg_type, eventtype });
    }
    st.metrics.inbound.fetch_add(1, Ordering::Relaxed);
    let ctx_id = secure::new_id("ctx");
    let ttl = if app.is_long_conn() { LONG_CTX_MS } else { URL_CTX_MS };
    st.db
        .exec(
            "INSERT INTO aibot_ctx (id, app_id, msgid, req_id, response_url, chat_type, chat_id, from_user, event_id, expires_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![ctx_id.clone(), &app.id, &msgid, rid, response_url, &chat_type, &chat_id, &from_user, &id, now + ttl, now],
        )
        .await?;
    if let Some((kind, url, key)) = media {
        let (st2, app2, eid) = (st.clone(), app.clone(), id.clone());
        tokio::spawn(async move { fetch_media(&st2, &app2, &eid, kind, &url, key.as_deref()).await });
    }
    Ok(Stored { event_id: id, ctx_id, is_new: true, msg_type, eventtype })
}

/// Download (valid ~5 minutes), decrypt and store the media of one inbound message, then release the event.
async fn fetch_media(st: &St, app: &AppRow, event_id: &str, kind: &str, url: &str, aeskey: Option<&str>) {
    let res: Result<String, String> = async {
        let resp = st.http.get(url).send().await.map_err(|e| e.without_url().to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        let name = resp.headers().get("content-disposition").and_then(|v| v.to_str().ok()).and_then(|cd| cd.split("filename=").nth(1)).map(|n| n.trim().trim_matches('"').to_string()).filter(|n| !n.is_empty());
        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(String::from);
        let raw = resp.bytes().await.map_err(|e| e.without_url().to_string())?.to_vec();
        let bytes = match aeskey {
            Some(k) if !k.is_empty() => wecom_crypto::decrypt_media(k, &raw).map_err(|e| format!("decrypt: {e}"))?,
            _ => raw,
        };
        let default = match kind { "image" => "image.jpg", "video" => "video.mp4", _ => "file" };
        media::save(st, &app.id, "down", kind, Some(name.as_deref().unwrap_or(default)), ct.as_deref(), &bytes, None).await.map_err(|e| e.to_string())
    }
    .await;
    match res {
        Ok(mid) => {
            db::note(st.db.exec("UPDATE inbox SET media_id = ?, state = 'pending' WHERE id = ? AND state = 'fetching'", p![mid, event_id]).await, "UPDATE inbox SET media_id = ?, state = 'pending' WHERE id = ");
        }
        Err(e) => {
            tracing::warn!(event_id, "aibot media fetch failed: {e}");
            db::note(st.db.exec("UPDATE inbox SET state = 'pending', last_error = ? WHERE id = ? AND state = 'fetching'", p![format!("media fetch: {e}"), event_id]).await, "UPDATE inbox SET state = 'pending', last_error = ? WHERE id ");
        }
    }
}

async fn on_long_conn_callback(st: &St, app: &AppRow, raw: &str, frame: &Value) {
    let body = frame.get("body").cloned().unwrap_or(Value::Null);
    let rid = frame_req_id(frame).map(String::from);
    let raw_body = body.to_string();
    let _ = raw;
    // The session holds the app row from connect time; welcome text / flags edited since must apply to the next event.
    let fresh = apps::load(&st.db, &app.id).await.unwrap_or_else(|_| app.clone());
    let app = &fresh;
    match store_inbound(st, app, &raw_body, &body, rid.as_deref(), None).await {
        Ok(s) => {
            tracing::info!(app_id = %app.id, msg_type = %s.msg_type, is_new = s.is_new, "aibot long_conn inbound");
            if s.is_new && s.eventtype.as_deref() == Some("enter_chat") {
                if let (Some(w), Some(r)) = (app.welcome_text.clone().filter(|w| !w.is_empty()), rid) {
                    match call(st, &app.id, "aibot_respond_welcome_msg", Some(r), json!({"msgtype": "text", "text": {"content": w}})).await {
                        Ok(_) => tracing::info!(app_id = %app.id, "aibot welcome sent"),
                        Err(e) => {
                            let (code, reason): (&'static str, String) = match &e {
                                SendErr::Local(c, m) | SendErr::Retry(c, m) => (*c, m.clone()),
                                SendErr::Client(ce) => ("CLIENT", ce.to_string()),
                            };
                            tracing::warn!(app_id = %app.id, error_code = code, error = %reason, "aibot welcome send failed");
                        }
                    }
                }
            }
        }
        Err(e) => tracing::error!("aibot inbound store failed: {}", e.message),
    }
}

// ---------------------------------------------------------------- URL callback mode

fn crypto(st: &St, app: &AppRow) -> Result<Crypto, ApiError> {
    let (Some(token), Some(key)) = (app.cb_token.as_deref(), app.cb_aes_key(st)) else {
        return Err(ApiError::new(409, "CALLBACK_NOT_CONFIGURED", "该智能机器人还没有回调 Token / EncodingAESKey", "在控制台应用详情里重新生成"));
    };
    // Smart robots use an empty receiveid (enterprise-internal robot).
    Crypto::new(token, &key, "").map_err(|_| ApiError::new(409, "CALLBACK_NOT_CONFIGURED", "EncodingAESKey 格式不对（43 位）", "在控制台应用详情里重新生成"))
}

async fn url_app(st: &St, id: &str) -> Result<AppRow, ApiError> {
    let app = apps::load(&st.db, id).await?;
    if !app.enabled || !app.is_aibot() || app.aibot_mode.as_deref() != Some("url_cb") {
        return Err(ApiError::not_found("应用"));
    }
    Ok(app)
}

/// GET /cb/aibot/{app}: URL verification. Must answer with the bare plaintext echostr within 1 second.
pub async fn cb_verify(st: &St, app_id: &str, q: &CbQuery) -> Result<String, ApiError> {
    let app = url_app(st, app_id).await?;
    let c = crypto(st, &app)?;
    let echo = q.echostr.as_deref().unwrap_or("");
    c.verify(&q.msg_signature, &q.timestamp, &q.nonce, echo).map_err(|_| {
        tracing::warn!(app_id = %app.id, "aibot callback verify: bad signature");
        ApiError::new(403, "BAD_SIGNATURE", "签名校验失败", "检查回调 Token 是否与企业微信后台一致（智能机器人有自己独立的 Token / EncodingAESKey）")
    })?;
    crate::inbox::check_ts_window(&q.timestamp)?;
    let plain = c.decrypt(echo).map_err(|e| ApiError::new(403, "BAD_CIPHERTEXT", format!("解密失败: {e}"), "检查 EncodingAESKey 是否与企业微信后台一致"))?;
    Ok(String::from_utf8_lossy(&plain).to_string())
}

fn stream_reply(id: &str, finish: bool, content: &str, msg_item: Option<Value>, feedback: Option<&str>) -> Value {
    let mut s = json!({"id": id, "finish": finish, "content": content});
    if let Some(m) = msg_item {
        s["msg_item"] = m;
    }
    if let Some(f) = feedback {
        s["feedback"] = json!({"id": f});
    }
    json!({"msgtype": "stream", "stream": s})
}

async fn stream_state(st: &St, app: &AppRow, stream_id: &str) -> Result<Value, ApiError> {
    let r = st.db.one("SELECT * FROM aibot_stream WHERE app_id = ? AND stream_id = ?", p![&app.id, stream_id]).await?;
    let Some(r) = r else {
        return Ok(stream_reply(stream_id, true, "", None, None));
    };
    let ttl = if app.is_long_conn() { LONG_STREAM_MS } else { URL_STREAM_MS };
    let mut finish = db::i(&r, "finish") == 1;
    if !finish && now_ms() - db::i(&r, "started_at") > ttl - STREAM_AUTOFINISH_MS {
        // End the stream a little early, with whatever content exists, instead of letting the
        // client hit the hard timeout and show its own fallback copy.
        finish = true;
        db::note(st.db.exec("UPDATE aibot_stream SET finish = 1 WHERE app_id = ? AND stream_id = ?", p![&app.id, stream_id]).await, "UPDATE aibot_stream SET finish = 1 WHERE app_id = ? AND stre");
    }
    let items = if finish { db::os(&r, "msg_item").and_then(|s| serde_json::from_str::<Value>(&s).ok()) } else { None };
    Ok(stream_reply(stream_id, finish, &db::s(&r, "content"), items, db::os(&r, "feedback_id").as_deref()))
}

fn placeholder_of(app: &AppRow) -> String {
    app.stream_placeholder.clone().filter(|w| !w.is_empty()).unwrap_or_default()
}

/// POST /cb/aibot/{app}: verify, decrypt, store. Returns the encrypted passive reply, or None for an empty 200.
pub async fn cb_receive(st: &St, app_id: &str, q: &CbQuery, body: &str) -> Result<Option<String>, ApiError> {
    let app = url_app(st, app_id).await?;
    let c = crypto(st, &app)?;
    let outer: Value = serde_json::from_str(body).map_err(|_| ApiError::bad("回调体不是 JSON", "智能机器人的 URL 回调是 JSON：{\"encrypt\": \"...\"}"))?;
    let enc = outer.get("encrypt").and_then(Value::as_str).ok_or_else(|| ApiError::bad("缺少 encrypt 字段", ""))?;
    c.verify(&q.msg_signature, &q.timestamp, &q.nonce, enc).map_err(|_| {
        tracing::warn!(app_id = %app.id, "aibot callback: bad signature");
        ApiError::new(403, "BAD_SIGNATURE", "签名校验失败", "")
    })?;
    crate::inbox::check_ts_window(&q.timestamp)?;
    let plain = c.decrypt(enc).map_err(|e| {
        tracing::warn!(app_id = %app.id, "aibot callback: decrypt failed");
        ApiError::new(403, "BAD_CIPHERTEXT", format!("解密失败: {e}"), "")
    })?;
    let raw = String::from_utf8_lossy(&plain).to_string();
    let b: Value = serde_json::from_str(&raw).map_err(|_| ApiError::bad("解密后的明文不是 JSON", ""))?;
    let ts = (now_ms() / 1000).to_string();
    let seal = |v: Value| Some(c.encrypt_reply_json(v.to_string().as_bytes(), &ts, &q.nonce));

    // Stream refresh: WeCom polls for the latest content of a stream we opened. [待实测: exact refresh payload]
    if b.get("msgtype").and_then(Value::as_str) == Some("stream") {
        let sid = b.pointer("/stream/id").and_then(Value::as_str).unwrap_or("");
        let reply = stream_state(st, &app, sid).await?;
        tracing::info!(app_id = %app.id, stream_id = %sid, inbound = %raw, reply = %reply, "aibot stream refresh");
        return Ok(seal(reply));
    }
    let response_url = b.get("response_url").and_then(Value::as_str).map(String::from);
    let stored = store_inbound(st, &app, &raw, &b, None, response_url).await?;
    tracing::info!(app_id = %app.id, msg_type = %stored.msg_type, is_new = stored.is_new, "aibot url_cb inbound");
    if stored.msg_type == "event" {
        if stored.is_new && stored.eventtype.as_deref() == Some("enter_chat") {
            if let Some(w) = app.welcome_text.clone().filter(|w| !w.is_empty()) {
                tracing::info!(app_id = %app.id, "aibot welcome sent (passive reply)");
                return Ok(seal(json!({"msgtype": "text", "text": {"content": w}})));
            }
        }
        return Ok(None);
    }
    if app.sync_reply && app.hook_url.is_some() && stored.is_new {
        // One HTTP round trip: the webhook's response body is the passive reply. WeCom waits ~5s.
        match crate::inbox::deliver_sync(st, &app, &stored.event_id, std::time::Duration::from_secs(4)).await {
            Ok(Some(reply)) => {
                tracing::info!(app_id = %app.id, event_id = %stored.event_id, "aibot sync passive reply");
                return Ok(seal(reply));
            }
            Ok(None) => {}
            Err(why) => {
                // Say what went wrong in the chat instead of leaving WeCom's generic fallback copy.
                tracing::warn!(app_id = %app.id, event_id = %stored.event_id, error = %why, "aibot sync forward failed");
                let id = secure::random_hex(8);
                return Ok(seal(stream_reply(&id, true, &format!("错误：消息没能转给后端服务（{why}）。消息已保存，会自动重试。"), None, None)));
            }
        }
    }
    if app.auto_stream {
        // Answer with an open stream; the caller fills it through PATCH /v1/aibot/streams/{id}.
        let existing = st.db.one("SELECT stream_id FROM aibot_stream WHERE app_id = ? AND ctx_id = ? ORDER BY started_at LIMIT 1", p![&app.id, &stored.ctx_id]).await?;
        let sid = match existing {
            Some(r) => db::s(&r, "stream_id"),
            None => {
                let sid = secure::random_hex(8);
                let now = now_ms();
                st.db.exec("INSERT INTO aibot_stream (stream_id, app_id, ctx_id, content, finish, started_at, updated_at) VALUES (?,?,?,?,?,?,?)", p![sid.clone(), &app.id, &stored.ctx_id, placeholder_of(&app), 0i64, now, now]).await?;
                sid
            }
        };
        let reply = stream_state(st, &app, &sid).await?;
        tracing::info!(app_id = %app.id, stream_id = %sid, ctx_id = %stored.ctx_id, reply = %reply, "aibot auto_stream open");
        return Ok(seal(reply));
    }
    Ok(None)
}

/// Console self-check: sign a GET verification and a POST callback with the stored credentials and run them
/// through the same code path as WeCom would. Nothing is stored.
pub async fn selftest(st: &St, app: &AppRow) -> Result<Value, ApiError> {
    let c = crypto(st, app)?;
    let ts = (now_ms() / 1000).to_string();
    let echo = c.encrypt(b"gateway-selftest");
    let sig = c.signature(&ts, "selftest", &echo);
    let q = CbQuery { msg_signature: sig, timestamp: ts.clone(), nonce: "selftest".to_string(), echostr: Some(echo) };
    let get_ok = cb_verify(st, &app.id, &q).await.map(|p| p == "gateway-selftest").unwrap_or(false);
    let enc = c.encrypt(br#"{"msgtype":"text","text":{"content":"selftest"}}"#);
    let post_ok = c.verify(&c.signature(&ts, "selftest", &enc), &ts, "selftest", &enc).is_ok() && c.decrypt(&enc).is_ok();
    Ok(json!({"get_verify": get_ok, "post_decrypt": post_ok, "callback_url": format!("{}/cb/aibot/{}", st.cfg.public_base.trim_end_matches('/'), app.id)}))
}

// ---------------------------------------------------------------- contexts, limits, API helpers

pub struct Ctx {
    pub id: String,
    pub req_id: Option<String>,
    pub response_url: Option<String>,
    pub chat_id: Option<String>,
    pub expires_at: i64,
}

async fn ctx_by_event(st: &St, app_id: &str, event_id: &str) -> anyhow::Result<Option<Ctx>> {
    Ok(st.db.one("SELECT * FROM aibot_ctx WHERE app_id = ? AND event_id = ?", p![app_id, event_id]).await?.map(|r| Ctx {
        id: db::s(&r, "id"),
        req_id: db::os(&r, "req_id"),
        response_url: db::os(&r, "response_url"),
        chat_id: db::os(&r, "chat_id"),
        expires_at: db::i(&r, "expires_at"),
    }))
}

fn perr(status: u16, code: &str) -> ApiError {
    let i = errors::platform(code).expect("known platform code");
    ApiError::new(status, code, i.message, i.fix)
}

/// Checks at enqueue time: the reply target exists and is still open, and the conversation is under the rate limit.
pub async fn precheck(st: &St, app: &AppRow, req: &SendReq) -> Result<(), ApiError> {
    let chat = match req.reply_to.as_deref().filter(|s| !s.is_empty()) {
        Some(ev) => {
            let c = ctx_by_event(st, &app.id, ev).await?.ok_or_else(|| ApiError::not_found("要回复的入站事件"))?;
            if c.expires_at < now_ms() {
                return Err(perr(409, "AIBOT_CTX_EXPIRED"));
            }
            c.chat_id.unwrap_or_default()
        }
        None => req.chat_id.clone().unwrap_or_default(),
    };
    let key = format!("aibot:{}:{}", app.id, chat);
    if !st.check_window(&format!("{key}:m"), CHAT_PER_MIN, 60) || !st.check_window(&format!("{key}:h"), CHAT_PER_HOUR, 3600) {
        let mut e = perr(429, "AIBOT_RATE_LIMIT");
        e.retry_after = Some(60);
        return Err(e);
    }
    Ok(())
}

fn send_err_to_api(e: SendErr) -> ApiError {
    match e {
        SendErr::Retry(code, m) => perr(503, code).with_detail(json!({"reason": m})),
        SendErr::Local(code, m) => match errors::platform(code) {
            Some(i) => ApiError::new(502, code, i.message, i.fix).with_detail(json!({"reason": m})),
            None => ApiError::new(502, code, m, ""),
        },
        SendErr::Client(e) => apps::wecom_to_api(&e, "aibot"),
    }
}

/// Upload a gateway media file to the smart robot (chunked, md5 checked) and return WeCom's media_id (3 days).
async fn upload_media(st: &St, app: &AppRow, gid: &str) -> Result<String, SendErr> {
    let local = |m: String| SendErr::Local("INTERNAL", m);
    let m = st.db.one("SELECT * FROM media WHERE id = ? AND app_id = ?", p![gid, &app.id]).await.map_err(|e| local(e.to_string()))?.ok_or_else(|| SendErr::Local("MEDIA_MISSING", "media row gone".into()))?;
    if let (Some(w), Some(exp)) = (db::os(&m, "wecom_media_id"), db::oi(&m, "wecom_expires_at")) {
        if exp > now_ms() {
            return Ok(w);
        }
    }
    let bytes = tokio::fs::read(db::s(&m, "path")).await.map_err(|_| SendErr::Local("MEDIA_MISSING", "local file missing".into()))?;
    if bytes.len() < 5 {
        return Err(SendErr::Local("MEDIA_INVALID", "上传的文件至少 5 字节".into()));
    }
    let chunks: Vec<&[u8]> = bytes.chunks(CHUNK).collect();
    if chunks.len() > 100 {
        return Err(SendErr::Local("MEDIA_INVALID", "文件超过 100 个分片".into()));
    }
    let init = call(
        st,
        &app.id,
        "aibot_upload_media_init",
        None,
        json!({"type": db::s(&m, "kind"), "filename": db::os(&m, "filename").unwrap_or_else(|| "file".into()), "total_size": bytes.len(), "total_chunks": chunks.len(), "md5": hex::encode(Md5::digest(&bytes))}),
    )
    .await?;
    let upload_id = init.pointer("/body/upload_id").or_else(|| init.get("upload_id")).and_then(Value::as_str).ok_or_else(|| SendErr::Local("AIBOT_UPSTREAM", "init 响应里没有 upload_id".into()))?.to_string();
    for (i, c) in chunks.iter().enumerate() {
        call(st, &app.id, "aibot_upload_media_chunk", None, json!({"upload_id": upload_id, "chunk_index": i, "base64_data": base64::engine::general_purpose::STANDARD.encode(c)})).await?;
    }
    let fin = call(st, &app.id, "aibot_upload_media_finish", None, json!({"upload_id": upload_id})).await?;
    let mid = fin.pointer("/body/media_id").or_else(|| fin.get("media_id")).and_then(Value::as_str).ok_or_else(|| SendErr::Local("AIBOT_UPSTREAM", "finish 响应里没有 media_id".into()))?.to_string();
    db::note(st.db.exec("UPDATE media SET wecom_media_id = ?, wecom_expires_at = ? WHERE id = ?", p![&mid, now_ms() + 3 * 86400 * 1000 - 3600 * 1000, gid]).await, "UPDATE media SET wecom_media_id = ?, wecom_expires_at = ? WH");
    Ok(mid)
}

/// Outbox path: one message to the smart robot, by whichever route its mode and request allow.
pub async fn send(st: &St, app: &AppRow, req: &SendReq) -> Result<Value, SendErr> {
    let t = req.r#type.as_str();
    let local = |m: String| SendErr::Local("INTERNAL", m);
    let reply = req.reply_to.as_deref().filter(|s| !s.is_empty());
    let ctx = match reply {
        Some(ev) => Some(ctx_by_event(st, &app.id, ev).await.map_err(|e| local(e.to_string()))?.ok_or_else(|| SendErr::Local("AIBOT_CTX_EXPIRED", "回复的入站事件不存在".into()))?),
        None => None,
    };
    if let Some(c) = &ctx {
        if c.expires_at < now_ms() {
            return Err(SendErr::Local("AIBOT_CTX_EXPIRED", "回复窗口已过".into()));
        }
    }
    if app.is_long_conn() {
        let payload = match t {
            "markdown" => json!({"content": req.content}),
            "template_card" => req.data.clone().unwrap_or(Value::Null),
            _ => json!({"media_id": upload_media(st, app, req.media_id.as_deref().unwrap_or("")).await?}),
        };
        let v = match ctx {
            Some(c) => call(st, &app.id, "aibot_respond_msg", c.req_id, json!({"msgtype": t, t: payload})).await?,
            None => {
                let ct = if req.chat_type.as_deref() == Some("group") { 2 } else { 1 };
                call(st, &app.id, "aibot_send_msg", None, json!({"chatid": req.chat_id, "chat_type": ct, "msgtype": t, t: payload})).await?
            }
        };
        return Ok(json!({"errcode": 0, "errmsg": "ok", "msgid": frame_req_id(&v)}));
    }
    // url_cb: the only way out is the one-shot response_url of an inbound message.
    let c = ctx.ok_or_else(|| SendErr::Local("AIBOT_NO_ROUTE", "URL 回调模式必须用 reply_to".into()))?;
    let url = c.response_url.clone().filter(|u| u.starts_with(&format!("{}/aibot/response?", st.client.base()))).ok_or_else(|| SendErr::Local("AIBOT_NO_ROUTE", "这条消息没有可用的 response_url".into()))?;
    // An auto_stream app already answered this message with an open stream. While that stream is still
    // open, deliver the reply into it (one message, no duplicate); once it is finished or timed out, fall
    // back to the one-shot response_url push.
    if app.auto_stream && t == "markdown" {
        let ttl = URL_STREAM_MS;
        let open = st.db.one("SELECT * FROM aibot_stream WHERE app_id = ? AND ctx_id = ? AND finish = 0 ORDER BY started_at LIMIT 1", p![&app.id, &c.id]).await.map_err(|e| local(e.to_string()))?;
        if let Some(r) = open.filter(|r| now_ms() - db::i(r, "started_at") <= ttl - STREAM_AUTOFINISH_MS) {
            let content = req.content.clone().unwrap_or_default();
            if content.len() <= STREAM_MAX_BYTES {
                let n = st.db.exec("UPDATE aibot_stream SET content = ?, finish = 1, updated_at = ? WHERE app_id = ? AND stream_id = ? AND finish = 0", p![&content, now_ms(), &app.id, db::s(&r, "stream_id")]).await.map_err(|e| local(e.to_string()))?;
                if n > 0 {
                    return Ok(json!({"errcode": 0, "errmsg": "ok", "via": "stream"}));
                }
            }
        }
    }
    let n = st.db.exec("UPDATE aibot_ctx SET response_url_used = 1 WHERE id = ? AND response_url_used = 0", p![&c.id]).await.map_err(|e| local(e.to_string()))?;
    if n == 0 {
        return Err(SendErr::Local("AIBOT_RESPONSE_URL_USED", "response_url 已用过".into()));
    }
    let payload = match t {
        "markdown" => json!({"msgtype": "markdown", "markdown": {"content": req.content}}),
        _ => json!({"msgtype": "template_card", "template_card": req.data}),
    };
    // At most once: a timeout may still have delivered, so a failed call is not retried automatically.
    match st.client.post_response_url(&url, &payload).await {
        Ok(v) => Ok(v),
        Err(wecom_client::ClientError::Network(m)) => Err(SendErr::Local("UPSTREAM_UNAVAILABLE", format!("{m}（response_url 只能调用一次，网关不自动重试，避免重复发送）"))),
        Err(e) => Err(SendErr::Client(e)),
    }
}

// ---------------------------------------------------------------- streams and card updates (caller API)

async fn images_item(st: &St, app: &AppRow, ids: &[String]) -> Result<Value, ApiError> {
    if ids.len() > 10 {
        return Err(ApiError::bad("流式消息最多带 10 张图片", ""));
    }
    let mut out = vec![];
    for id in ids {
        let m = media::get(st, &app.id, id).await?;
        if db::s(&m, "kind") != "image" {
            return Err(ApiError::new(400, "MEDIA_KIND_MISMATCH", "images 里只能放 image 类型的媒体", ""));
        }
        let bytes = tokio::fs::read(db::s(&m, "path")).await.map_err(|_| ApiError::new(404, "MEDIA_NOT_FOUND", "媒体文件已被清理", "重新上传"))?;
        out.push(json!({"msgtype": "image", "image": {"base64": base64::engine::general_purpose::STANDARD.encode(&bytes), "md5": hex::encode(Md5::digest(&bytes))}}));
    }
    Ok(Value::Array(out))
}

async fn open_ctx(st: &St, app: &AppRow, event_id: &str) -> Result<Ctx, ApiError> {
    let c = ctx_by_event(st, &app.id, event_id).await?.ok_or_else(|| ApiError::not_found("要回复的入站事件"))?;
    if c.expires_at < now_ms() {
        return Err(perr(409, "AIBOT_CTX_EXPIRED"));
    }
    Ok(c)
}

pub async fn stream_create(st: &St, app: &AppRow, body: &Value) -> Result<Value, ApiError> {
    let ev = body.get("reply_to").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| ApiError::bad("缺少 reply_to（入站事件 id）", ""))?;
    let c = open_ctx(st, app, ev).await?;
    let ttl = if app.is_long_conn() { LONG_STREAM_MS } else { URL_STREAM_MS };
    if !app.is_long_conn() {
        // URL mode: WeCom only polls a stream that was opened in the first passive reply (auto_stream).
        let r = st.db.one("SELECT stream_id, started_at FROM aibot_stream WHERE app_id = ? AND ctx_id = ? ORDER BY started_at LIMIT 1", p![&app.id, &c.id]).await?;
        return match r {
            Some(r) => Ok(json!({"stream_id": db::s(&r, "stream_id"), "expires_at": db::i(&r, "started_at") + ttl})),
            None => Err(ApiError::new(409, "AIBOT_NO_ROUTE", "这条消息没有被动流式：URL 回调模式只能在首次回调的返回包里开启流式", "在应用上开启 auto_stream，之后每条新消息会自动开一个流")),
        };
    }
    let sid = secure::random_hex(8);
    let now = now_ms();
    st.db.exec("INSERT INTO aibot_stream (stream_id, app_id, ctx_id, content, finish, started_at, updated_at) VALUES (?,?,?,?,?,?,?)", p![sid.clone(), &app.id, &c.id, placeholder_of(app), 0i64, now, now]).await?;
    Ok(json!({"stream_id": sid, "expires_at": now + ttl}))
}

pub async fn stream_patch(st: &St, app: &AppRow, sid: &str, body: &Value) -> Result<Value, ApiError> {
    let r = st.db.one("SELECT * FROM aibot_stream WHERE app_id = ? AND stream_id = ?", p![&app.id, sid]).await?.ok_or_else(|| ApiError::not_found("流"))?;
    if db::i(&r, "finish") == 1 {
        return Err(ApiError::new(409, "STREAM_FINISHED", "这个流已经结束", "新开一个流"));
    }
    let ttl = if app.is_long_conn() { LONG_STREAM_MS } else { URL_STREAM_MS };
    if now_ms() - db::i(&r, "started_at") > ttl {
        db::note(st.db.exec("UPDATE aibot_stream SET finish = 1 WHERE app_id = ? AND stream_id = ?", p![&app.id, sid]).await, "UPDATE aibot_stream SET finish = 1 WHERE app_id = ? AND stre");
        return Err(perr(409, "AIBOT_STREAM_TIMEOUT"));
    }
    let finish = body.get("finish").and_then(Value::as_bool).unwrap_or(false);
    let append = body.get("append").and_then(Value::as_bool).unwrap_or(false);
    let old = db::s(&r, "content");
    let content = match body.get("content").and_then(Value::as_str) {
        Some(c) if append => format!("{old}{c}"),
        Some(c) => c.to_string(),
        None => old,
    };
    if content.len() > STREAM_MAX_BYTES {
        return Err(ApiError::new(400, "CONTENT_TOO_LONG", format!("流式 content 为 {} 字节，超过 {STREAM_MAX_BYTES} 字节上限", content.len()), "缩短内容；网关不会静默截断").with_detail(json!({"byte_len": content.len(), "limit": STREAM_MAX_BYTES})));
    }
    let ids: Vec<String> = body.get("images").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if !ids.is_empty() && !finish {
        return Err(ApiError::bad("images 只能在 finish=true 的那一次带", ""));
    }
    let items = if ids.is_empty() { None } else { Some(images_item(st, app, &ids).await?) };
    if app.is_long_conn() {
        let c = st.db.one("SELECT * FROM aibot_ctx WHERE id = ?", p![db::s(&r, "ctx_id")]).await?.ok_or_else(|| ApiError::not_found("会话上下文"))?;
        if db::i(&c, "expires_at") < now_ms() {
            return Err(perr(409, "AIBOT_CTX_EXPIRED"));
        }
        let msg = stream_reply(sid, finish, &content, items.clone(), db::os(&r, "feedback_id").as_deref());
        call(st, &app.id, "aibot_respond_msg", db::os(&c, "req_id"), msg).await.map_err(send_err_to_api)?;
    }
    st.db
        .exec(
            "UPDATE aibot_stream SET content = ?, finish = ?, msg_item = ?, updated_at = ? WHERE app_id = ? AND stream_id = ?",
            p![&content, finish as i64, items.map(|i| i.to_string()), now_ms(), &app.id, sid],
        )
        .await?;
    Ok(json!({"stream_id": sid, "finish": finish, "content_bytes": content.len(), "mode": app.aibot_mode}))
}

pub async fn card_update(st: &St, app: &AppRow, body: &Value) -> Result<Value, ApiError> {
    if !app.is_long_conn() {
        return Err(ApiError::new(409, "AIBOT_NO_ROUTE", "URL 回调模式下，卡片更新只能放在 template_card_event 回调的返回包里", "需要异步更新卡片请改用长连接模式"));
    }
    let ev = body.get("event_id").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| ApiError::bad("缺少 event_id（template_card_event 的事件 id）", ""))?;
    let card = body.get("template_card").filter(|c| c.is_object()).ok_or_else(|| ApiError::bad("缺少 template_card 对象", ""))?;
    if card.get("task_id").and_then(Value::as_str).map(|t| t.is_empty()).unwrap_or(true) {
        return Err(ApiError::bad("template_card.task_id 必须与事件里的 task_id 一致", ""));
    }
    let c = open_ctx(st, app, ev).await?;
    let mut b = json!({"response_type": "update_template_card", "template_card": card});
    if let Some(u) = body.get("userids") {
        b["userids"] = u.clone();
    }
    call(st, &app.id, "aibot_respond_update_msg", c.req_id, b).await.map_err(send_err_to_api)?;
    Ok(json!({"ok": true}))
}

/// Recent conversations with an open reply window, for choosing push targets in the console.
pub async fn chats(st: &St, app_id: &str) -> Result<Value, ApiError> {
    let rows = st.db.all("SELECT chat_id, chat_type, MAX(created_at) AS last_at, MAX(expires_at) AS exp FROM aibot_ctx WHERE app_id = ? AND chat_id IS NOT NULL AND chat_id <> '' GROUP BY chat_id, chat_type ORDER BY last_at DESC LIMIT 50", p![app_id]).await?;
    let now = now_ms();
    Ok(json!({"chats": rows.iter().map(|r| json!({"chat_id": db::s(r, "chat_id"), "chat_type": db::s(r, "chat_type"), "last_at": db::i(r, "last_at"), "reply_window_left_ms": (db::i(r, "exp") - now).max(0)})).collect::<Vec<_>>()}))
}
