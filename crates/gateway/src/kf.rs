//! WeChat Customer Service (微信客服). Same shape as the app channel: the encrypted callback only says "there is
//! news" (kf_msg_or_event + a short-lived Token); the gateway then pulls the messages with sync_msg and a stored
//! cursor, dedups them into the inbox by msgid, and the normal webhook delivery takes over. Sending is limited by
//! WeCom to 5 messages per customer message within 48 hours; the gateway enforces both and says so clearly.

use crate::{
    apps::{self, AppRow},
    db::{self, now_ms},
    errors::ApiError,
    p, secure, St,
};
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, sync::atomic::Ordering, time::Duration};

pub const MAX_SENDS: i64 = 5;
pub const WINDOW_MS: i64 = 48 * 3600 * 1000;
const MAX_PAGES: usize = 20;
const SEND_TYPES: &[&str] = &["text", "image", "voice", "video", "file", "link", "miniprogram", "msgmenu", "location", "ca_link"];

static PULL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn is_kf(app: &AppRow) -> bool {
    app.kind == "kf"
}

pub fn require_kf(app: &AppRow) -> Result<(), ApiError> {
    if is_kf(app) {
        Ok(())
    } else {
        Err(ApiError::new(409, "NOT_KF_APP", "这不是微信客服通道", "新建应用时选择 kind=kf"))
    }
}

/// Upstream call with one retry on an expired token.
async fn call(st: &St, app: &AppRow, ctx: &'static str, path: &str, payload: &Value) -> Result<Value, ApiError> {
    let mut token = apps::token(st, app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let mut r = st.client.kf_post(ctx, path, &token, payload).await;
    if let Err(wecom_client::ClientError::Wecom(e)) = &r {
        if e.errcode == 40014 || e.errcode == 42001 {
            apps::invalidate(st, app, &token).await;
            token = apps::token(st, app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
            r = st.client.kf_post(ctx, path, &token, payload).await;
        }
    }
    r.map_err(|e| apps::wecom_to_api(&e, ctx))
}

// ---------------------------------------------------------------- accounts

pub async fn account_list(st: &St, app: &AppRow) -> Result<Value, ApiError> {
    call(st, app, "kf/account/list", "kf/account/list", &json!({"offset": 0, "limit": 100})).await
}
/// Avatar: either a WeCom temp media_id, or `media_ref` (a gateway media id from the upload endpoint).
pub async fn account_add(st: &St, app: &AppRow, name: &str, media_id: &str, media_ref: Option<&str>) -> Result<Value, ApiError> {
    let resolved;
    let media_id = match media_ref.filter(|r| !r.is_empty()) {
        Some(r) => {
            let token = apps::token(st, app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
            resolved = crate::outbox::wecom_media_id(st, app, &token, r).await.map_err(|e| match e {
                crate::outbox::SendErr::Client(c) => apps::wecom_to_api(&c, "media/upload"),
                crate::outbox::SendErr::Local(c, m) | crate::outbox::SendErr::Retry(c, m) => ApiError::new(409, "KF_MEDIA", format!("{c}: {m}"), "先用上传接口传图片，再把返回的 id 填进 media_ref"),
            })?;
            resolved.as_str()
        }
        None => media_id,
    };
    if name.trim().is_empty() || name.chars().count() > 16 {
        return Err(ApiError::bad("客服名称必须是 1-16 个字", ""));
    }
    if media_id.is_empty() {
        return Err(ApiError::bad("需要头像 media_id", "先用 /admin/v1/apps/{id}/media 上传一张图片（类型 image），拿到 media_id"));
    }
    call(st, app, "kf/account/add", "kf/account/add", &json!({"name": name.trim(), "media_id": media_id})).await
}
pub async fn account_update(st: &St, app: &AppRow, kfid: &str, name: Option<&str>, media_id: Option<&str>) -> Result<Value, ApiError> {
    let mut b = json!({"open_kfid": kfid});
    if let Some(n) = name {
        b["name"] = json!(n);
    }
    if let Some(m) = media_id {
        b["media_id"] = json!(m);
    }
    call(st, app, "kf/account/update", "kf/account/update", &b).await
}
pub async fn account_del(st: &St, app: &AppRow, kfid: &str) -> Result<Value, ApiError> {
    call(st, app, "kf/account/del", "kf/account/del", &json!({"open_kfid": kfid})).await
}
/// Contact way: the customer service link a customer opens in WeChat (also usable as a QR code).
pub async fn contact_way(st: &St, app: &AppRow, kfid: &str, scene: Option<&str>) -> Result<Value, ApiError> {
    let mut b = json!({"open_kfid": kfid});
    if let Some(s) = scene.filter(|s| !s.is_empty()) {
        if s.len() > 32 || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(ApiError::bad("scene 只能是 32 位以内的字母、数字、下划线、横线", ""));
        }
        b["scene"] = json!(s);
    }
    call(st, app, "kf/add_contact_way", "kf/add_contact_way", &b).await
}

// ---------------------------------------------------------------- inbound

/// Callback hook (called after signature check, timestamp window and decryption). Only the pull trigger matters.
pub async fn on_callback(st: &St, app: &AppRow, f: &BTreeMap<String, String>) -> Result<(), ApiError> {
    if f.get("Event").map(String::as_str) != Some("kf_msg_or_event") {
        return Ok(());
    }
    let token = f.get("Token").cloned().filter(|t| !t.is_empty());
    let kfid = f.get("OpenKfId").cloned().unwrap_or_default();
    tracing::info!(app_id = %app.id, "kf callback: pull triggered");
    let (st, app) = (st.clone(), app.clone());
    tokio::spawn(async move {
        // the Token is single-purpose: used for this pull only and never logged
        if let Err(e) = pull(&st, &app, token.as_deref(), &kfid).await {
            tracing::warn!(app_id = %app.id, code = %e.code, "kf pull failed");
        }
    });
    Ok(())
}

/// Pull everything new for one app (optionally one kf account) and store it. Returns the number of new inbox rows.
pub async fn pull(st: &St, app: &AppRow, token: Option<&str>, open_kfid: &str) -> Result<u64, ApiError> {
    let _g = PULL_LOCK.lock().await;
    let mut cursor = st.db.one("SELECT cursor FROM kf_cursor WHERE app_id = ? AND open_kfid = ?", p![&app.id, open_kfid]).await?.map(|r| db::s(&r, "cursor"));
    let mut fresh = 0u64;
    for page in 0..MAX_PAGES {
        let mut body = json!({"limit": 1000});
        if let Some(c) = cursor.as_deref().filter(|c| !c.is_empty()) {
            body["cursor"] = json!(c);
        }
        if page == 0 {
            if let Some(t) = token {
                body["token"] = json!(t);
            }
        }
        if !open_kfid.is_empty() {
            body["open_kfid"] = json!(open_kfid);
        }
        let r = call(st, app, "kf/sync_msg", "kf/sync_msg", &body).await?;
        for m in r.get("msg_list").and_then(Value::as_array).cloned().unwrap_or_default() {
            fresh += ingest(st, app, &m).await?;
        }
        if let Some(nc) = r.get("next_cursor").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            cursor = Some(nc.to_string());
            st.db
                .exec(
                    "INSERT INTO kf_cursor (app_id, open_kfid, cursor, updated_at) VALUES (?,?,?,?) ON CONFLICT (app_id, open_kfid) DO UPDATE SET cursor = excluded.cursor, updated_at = excluded.updated_at",
                    p![&app.id, open_kfid, nc, now_ms()],
                )
                .await?;
        }
        if r.get("has_more").and_then(Value::as_i64).unwrap_or(0) == 0 {
            break;
        }
    }
    Ok(fresh)
}

/// Map one sync_msg item to (dedup key, msg_type, from_user, event json). Customer messages and events only:
/// the agent's own replies (origin 5) and system notes are not inbound traffic.
pub fn to_event(app_id: &str, event_id: &str, m: &Value) -> Option<(String, String, String, Value)> {
    let origin = m.get("origin").and_then(Value::as_i64).unwrap_or(0);
    let mt = m.get("msgtype").and_then(Value::as_str).unwrap_or("");
    if mt.is_empty() || !(origin == 3 || mt == "event") {
        return None;
    }
    let msgid = m.get("msgid").and_then(Value::as_str).unwrap_or("");
    let ext = m.get("external_userid").and_then(Value::as_str).unwrap_or("").to_string();
    let send_time = m.get("send_time").and_then(Value::as_i64);
    let dedup = if msgid.is_empty() {
        format!("k:{}:{}:{}", ext, send_time.unwrap_or(0), secure::fingerprint(&m.to_string()))
    } else {
        format!("k:{msgid}")
    };
    let mut fields: Map<String, Value> = m.as_object().cloned().unwrap_or_default();
    if let Some(mid) = m.get(mt).and_then(|x| x.get("media_id")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        fields.insert("MediaId".into(), json!(mid));
    }
    let content = if mt == "text" { m.pointer("/text/content").and_then(Value::as_str).map(String::from) } else { None };
    let ev = m.pointer("/event/event_type").and_then(Value::as_str);
    let event = json!({
        "event_id": event_id, "app_id": app_id, "channel": "kf", "msg_type": mt, "event": ev,
        "from_user": ext, "create_time": send_time, "msg_id": m.get("msgid"),
        "open_kfid": m.get("open_kfid"), "origin": origin,
        "content": content, "fields": fields,
    });
    Some((dedup, mt.to_string(), ext, event))
}

async fn ingest(st: &St, app: &AppRow, m: &Value) -> Result<u64, ApiError> {
    let id = secure::new_id("evt");
    let Some((dedup, mt, ext, event)) = to_event(&app.id, &id, m) else { return Ok(0) };
    let now = now_ms();
    let n = st
        .db
        .exec(
            "INSERT INTO inbox (id, app_id, dedup_key, msg_type, from_user, raw_xml, event_json, state, next_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![&id, &app.id, dedup, &mt, &ext, m.to_string(), event.to_string(), "pending", now, now],
        )
        .await?;
    if n == 0 {
        return Ok(0); // already seen: no quota reset, no second welcome
    }
    st.metrics.inbound.fetch_add(1, Ordering::Relaxed);
    let kfid = m.get("open_kfid").and_then(Value::as_str).unwrap_or("");
    let send_ms = m.get("send_time").and_then(Value::as_i64).unwrap_or(0) * 1000;
    if m.get("origin").and_then(Value::as_i64) == Some(3) && !ext.is_empty() && !kfid.is_empty() {
        // a customer message reopens the 48h window and resets the 5-message allowance (never backwards)
        st.db
            .exec(
                "INSERT INTO kf_quota (app_id, open_kfid, external_userid, last_in_ms, sent) VALUES (?,?,?,?,0) ON CONFLICT (app_id, open_kfid, external_userid) DO UPDATE SET last_in_ms = excluded.last_in_ms, sent = 0 WHERE kf_quota.last_in_ms < excluded.last_in_ms",
                p![&app.id, kfid, &ext, send_ms],
            )
            .await?;
    }
    if mt == "event" && event["event"].as_str() == Some("enter_session") {
        welcome(st, app, m, send_ms).await;
    }
    Ok(1)
}

/// enter_session: the welcome_code is valid for 20 seconds, so answer only fresh events.
async fn welcome(st: &St, app: &AppRow, m: &Value, send_ms: i64) {
    let Some(text) = app.welcome_text.clone().filter(|t| !t.is_empty()) else { return };
    let Some(code) = m.pointer("/event/welcome_code").and_then(Value::as_str).filter(|c| !c.is_empty()) else { return };
    if now_ms() - send_ms > 15_000 {
        return;
    }
    let body = json!({"code": code, "msgtype": "text", "text": {"content": text}});
    if let Err(e) = call(st, app, "kf/send_msg_on_event", "kf/send_msg_on_event", &body).await {
        tracing::warn!(app_id = %app.id, code = %e.code, "kf welcome failed");
    }
}

// ---------------------------------------------------------------- send

#[derive(Debug, PartialEq)]
pub enum Quota {
    Ok,
    NoSession,
    Expired,
    Exhausted,
}

/// Pure decision used for the error message: why is a send refused? `row` is (last_in_ms, sent).
pub fn quota_state(row: Option<(i64, i64)>, now: i64) -> Quota {
    match row {
        None => Quota::NoSession,
        Some((last, _)) if now - last >= WINDOW_MS => Quota::Expired,
        Some((_, sent)) if sent >= MAX_SENDS => Quota::Exhausted,
        Some(_) => Quota::Ok,
    }
}

pub fn check_send_body(b: &Value) -> Result<(String, String, String), ApiError> {
    let s = |k: &str| b.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (kfid, to, mt) = (s("open_kfid"), s("touser"), s("msgtype"));
    if kfid.is_empty() || to.is_empty() {
        return Err(ApiError::bad("open_kfid 和 touser（客户 external_userid）不能为空", "它们都在收到的客服消息里：event.open_kfid / from_user"));
    }
    if !SEND_TYPES.contains(&mt.as_str()) {
        return Err(ApiError::bad(format!("msgtype 只支持 {}", SEND_TYPES.join(" / ")), ""));
    }
    let Some(payload) = b.get(&mt).and_then(Value::as_object) else {
        return Err(ApiError::bad(format!("缺少 {mt} 对象"), "按企业微信客服「发送消息」文档填写对应字段"));
    };
    if mt == "text" {
        let c = payload.get("content").and_then(Value::as_str).unwrap_or("");
        if c.is_empty() {
            return Err(ApiError::bad("text.content 不能为空", ""));
        }
        if c.len() > 2048 {
            return Err(ApiError::new(400, "KF_TEXT_TOO_LONG", "文本超过 2048 字节，企业微信会截断", "拆成几条发，注意每条客户消息只能回 5 条"));
        }
    }
    Ok((kfid, to, mt))
}

pub async fn quota_row(st: &St, app_id: &str, kfid: &str, to: &str) -> Result<Option<(i64, i64)>, ApiError> {
    Ok(st.db.one("SELECT last_in_ms, sent FROM kf_quota WHERE app_id = ? AND open_kfid = ? AND external_userid = ?", p![app_id, kfid, to]).await?.map(|r| (db::i(&r, "last_in_ms"), db::i(&r, "sent"))))
}

/// image/voice/video/file may carry `media_ref` (a gateway media id from the upload endpoint): upload it to WeCom
/// with this app's token and swap in the real media_id. Done before the quota is touched.
async fn resolve_media(st: &St, app: &AppRow, b: &Value, mt: &str) -> Result<Value, ApiError> {
    let mut b = b.clone();
    if !matches!(mt, "image" | "voice" | "video" | "file") {
        return Ok(b);
    }
    let Some(r) = b[mt].get("media_ref").and_then(Value::as_str).map(String::from) else { return Ok(b) };
    let token = apps::token(st, app).await.map_err(|e| apps::wecom_to_api(&e, "gettoken"))?;
    let wid = crate::outbox::wecom_media_id(st, app, &token, &r).await.map_err(|e| match e {
        crate::outbox::SendErr::Client(c) => apps::wecom_to_api(&c, "media/upload"),
        crate::outbox::SendErr::Local(c, m) | crate::outbox::SendErr::Retry(c, m) => ApiError::new(409, "KF_MEDIA", format!("{c}: {m}"), "先用上传接口传文件，再把返回的 id 填进 media_ref"),
    })?;
    if let Some(o) = b[mt].as_object_mut() {
        o.remove("media_ref");
        o.insert("media_id".into(), json!(wid));
    }
    Ok(b)
}

pub async fn send(st: &St, app: &AppRow, b: &Value) -> Result<Value, ApiError> {
    let (kfid, to, mt) = check_send_body(b)?;
    let b = &resolve_media(st, app, b, &mt).await?;
    let now = now_ms();
    let n = st
        .db
        .exec(
            "UPDATE kf_quota SET sent = sent + 1 WHERE app_id = ? AND open_kfid = ? AND external_userid = ? AND sent < ? AND last_in_ms > ?",
            p![&app.id, &kfid, &to, MAX_SENDS, now - WINDOW_MS],
        )
        .await?;
    if n == 0 {
        return Err(match quota_state(quota_row(st, &app.id, &kfid, &to).await?, now) {
            Quota::NoSession | Quota::Ok => ApiError::new(409, "KF_NO_SESSION", "这个客户还没给该客服账号发过消息（或网关还没收到）", "客服只能回复主动来信的客户；让客户先发一条，或等回调拉取完成"),
            Quota::Expired => ApiError::new(409, "KF_WINDOW_EXPIRED", "客户最后一条消息已超过 48 小时，不能再回复", "等客户再次来信后才能发"),
            Quota::Exhausted => ApiError::new(409, "KF_QUOTA_EXHAUSTED", "这条客户消息的 5 次回复额度已用完", "客户再发一条消息后额度才会重置"),
        });
    }
    let mut out = json!({"open_kfid": kfid, "touser": to, "msgtype": mt, mt.clone(): b[&mt]});
    if let Some(id) = b.get("msgid").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        out["msgid"] = json!(id);
    }
    match call(st, app, "kf/send_msg", "kf/send_msg", &out).await {
        Ok(r) => {
            let left = quota_row(st, &app.id, &kfid, &to).await?.map(|(_, s)| (MAX_SENDS - s).max(0)).unwrap_or(0);
            Ok(json!({"msgid": r.get("msgid"), "remaining_replies": left}))
        }
        Err(e) => {
            db::note(st.db.exec("UPDATE kf_quota SET sent = sent - 1 WHERE app_id = ? AND open_kfid = ? AND external_userid = ? AND sent > 0", p![&app.id, &kfid, &to]).await, "UPDATE kf_quota refund");
            Err(e)
        }
    }
}

pub async fn status(st: &St, app: &AppRow) -> Result<Value, ApiError> {
    let cur = st.db.all("SELECT open_kfid, updated_at FROM kf_cursor WHERE app_id = ?", p![&app.id]).await?;
    let sessions = st.db.count("SELECT COUNT(*) FROM kf_quota WHERE app_id = ? AND last_in_ms > ?", p![&app.id, now_ms() - WINDOW_MS]).await?;
    let pending = st.db.count("SELECT COUNT(*) FROM inbox WHERE app_id = ? AND state IN ('pending','delivering')", p![&app.id]).await?;
    Ok(json!({
        "cursors": cur.iter().map(|r| json!({"open_kfid": db::s(r, "open_kfid"), "updated_at": db::i(r, "updated_at")})).collect::<Vec<_>>(),
        "open_sessions_48h": sessions, "inbox_pending": pending, "welcome_text": app.welcome_text,
        "limits": {"replies_per_customer_message": MAX_SENDS, "window_hours": 48},
    }))
}

/// Safety net: a missed callback must not lose messages (WeCom keeps them 3 days).
pub async fn poll_loop(st: St) {
    tokio::time::sleep(Duration::from_secs(45)).await;
    loop {
        if let Ok(rows) = st.db.all("SELECT * FROM apps WHERE kind = 'kf' AND enabled = 1", vec![]).await {
            for r in rows {
                let app = AppRow::from_row(&r);
                if let Err(e) = pull(&st, &app, None, "").await {
                    tracing::warn!(app_id = %app.id, code = %e.code, "kf poll failed");
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_rules() {
        let now = 10 * WINDOW_MS;
        assert_eq!(quota_state(None, now), Quota::NoSession);
        assert_eq!(quota_state(Some((now - 1000, 0)), now), Quota::Ok);
        assert_eq!(quota_state(Some((now - 1000, 4)), now), Quota::Ok);
        assert_eq!(quota_state(Some((now - 1000, 5)), now), Quota::Exhausted);
        assert_eq!(quota_state(Some((now - WINDOW_MS, 0)), now), Quota::Expired);
        assert_eq!(quota_state(Some((now - WINDOW_MS - 1, 9)), now), Quota::Expired);
    }

    #[test]
    fn send_body_validation() {
        let ok = json!({"open_kfid": "wk1", "touser": "wm1", "msgtype": "text", "text": {"content": "hi"}});
        assert_eq!(check_send_body(&ok).unwrap().2, "text");
        assert!(check_send_body(&json!({"touser": "wm1", "msgtype": "text", "text": {"content": "x"}})).is_err());
        assert!(check_send_body(&json!({"open_kfid": "k", "touser": "u", "msgtype": "evil", "evil": {}})).is_err());
        assert!(check_send_body(&json!({"open_kfid": "k", "touser": "u", "msgtype": "image"})).is_err());
        let long = "x".repeat(2049);
        let e = check_send_body(&json!({"open_kfid": "k", "touser": "u", "msgtype": "text", "text": {"content": long}})).unwrap_err();
        assert_eq!(e.code, "KF_TEXT_TOO_LONG");
    }

    #[test]
    fn event_mapping() {
        let text = json!({"msgid": "m1", "open_kfid": "wk1", "external_userid": "wm1", "send_time": 1700000000, "origin": 3, "msgtype": "text", "text": {"content": "hello"}});
        let (d, t, from, ev) = to_event("app_x", "evt_1", &text).unwrap();
        assert_eq!((d.as_str(), t.as_str(), from.as_str()), ("k:m1", "text", "wm1"));
        assert_eq!(ev["content"], "hello");
        let img = json!({"msgid": "m2", "open_kfid": "wk1", "external_userid": "wm1", "send_time": 1, "origin": 3, "msgtype": "image", "image": {"media_id": "MID"}});
        assert_eq!(to_event("a", "e", &img).unwrap().3["fields"]["MediaId"], "MID");
        let merged = json!({"msgid": "m3", "open_kfid": "wk1", "external_userid": "wm1", "send_time": 1, "origin": 3, "msgtype": "merged_msg", "merged_msg": {"title": "t", "item": []}});
        assert_eq!(to_event("a", "e", &merged).unwrap().3["fields"]["merged_msg"]["title"], "t");
        let enter = json!({"msgid": "m4", "open_kfid": "wk1", "external_userid": "wm1", "send_time": 1, "origin": 4, "msgtype": "event", "event": {"event_type": "enter_session", "welcome_code": "W"}});
        assert_eq!(to_event("a", "e", &enter).unwrap().3["event"], "enter_session");
        // the agent's own reply and system notes are not inbound
        let own = json!({"msgid": "m5", "origin": 5, "msgtype": "text", "text": {"content": "x"}});
        assert!(to_event("a", "e", &own).is_none());
        let sys = json!({"msgid": "m6", "origin": 4, "msgtype": "text", "text": {"content": "x"}});
        assert!(to_event("a", "e", &sys).is_none());
    }
}
