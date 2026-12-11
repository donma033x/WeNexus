use crate::{
    db::{self, now_ms, Db},
    errors::{from_errcode, ApiError},
    secure, St,
};
use serde_json::{json, Value};
use sqlx::any::AnyRow;
use wecom_client::{Client, ClientError};

#[derive(Clone)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub corp_id: String,
    pub agent_id: i64,
    pub secret_enc: Vec<u8>,
    pub key_version: i64,
    pub cb_token: Option<String>,
    pub cb_aes_key_enc: Option<Vec<u8>>,
    pub hook_url: Option<String>,
    pub hook_secret_enc: Option<Vec<u8>>,
    pub app_name: Option<String>,
    pub allow_users: String,
    pub allow_parties: String,
    pub allow_tags: String,
    pub status: String,
    pub error_code: Option<String>,
    pub enabled: bool,
    pub owner_id: Option<String>,
    pub last_verified_at: Option<i64>,
    pub created_at: i64,
    pub aibot_mode: Option<String>,
    pub bot_id: Option<String>,
    pub conn_state: Option<String>,
    pub conn_since: Option<i64>,
    pub last_ping_at: Option<i64>,
    pub last_error: Option<String>,
    pub welcome_text: Option<String>,
    pub auto_stream: bool,
    pub sync_reply: bool,
    pub stream_placeholder: Option<String>,
}

impl AppRow {
    pub fn from_row(r: &AnyRow) -> Self {
        AppRow {
            id: db::s(r, "id"),
            name: db::s(r, "name"),
            kind: db::s(r, "kind"),
            corp_id: db::s(r, "corp_id"),
            agent_id: db::i(r, "agent_id"),
            secret_enc: db::b(r, "secret_enc"),
            key_version: db::i(r, "key_version"),
            cb_token: db::os(r, "cb_token"),
            cb_aes_key_enc: db::ob(r, "cb_aes_key_enc"),
            hook_url: db::os(r, "hook_url"),
            hook_secret_enc: db::ob(r, "hook_secret_enc"),
            app_name: db::os(r, "app_name"),
            allow_users: db::s(r, "allow_users"),
            allow_parties: db::s(r, "allow_parties"),
            allow_tags: db::s(r, "allow_tags"),
            status: db::s(r, "status"),
            error_code: db::os(r, "error_code"),
            enabled: db::i(r, "enabled") == 1,
            owner_id: db::os(r, "owner_id"),
            last_verified_at: db::oi(r, "last_verified_at"),
            created_at: db::i(r, "created_at"),
            aibot_mode: db::os(r, "aibot_mode"),
            bot_id: db::os(r, "bot_id"),
            conn_state: db::os(r, "conn_state"),
            conn_since: db::oi(r, "conn_since"),
            last_ping_at: db::oi(r, "last_ping_at"),
            last_error: db::os(r, "last_error"),
            welcome_text: db::os(r, "welcome_text"),
            auto_stream: db::i(r, "auto_stream") == 1,
            sync_reply: db::i(r, "sync_reply") == 1,
            stream_placeholder: db::os(r, "stream_placeholder"),
        }
    }

    pub fn secret(&self, st: &St) -> anyhow::Result<String> {
        st.keys.decrypt_string(self.key_version, &self.secret_enc, "secret", &self.id)
    }
    pub fn cb_aes_key(&self, st: &St) -> Option<String> {
        let b = self.cb_aes_key_enc.as_ref()?;
        st.keys.decrypt_string(self.key_version, b, "cb_aes_key", &self.id).ok()
    }
    pub fn hook_secret(&self, st: &St) -> Option<String> {
        let b = self.hook_secret_enc.as_ref()?;
        st.keys.decrypt_string(self.key_version, b, "hook_secret", &self.id).ok()
    }

    pub fn is_aibot(&self) -> bool {
        self.kind == "aibot"
    }
    pub fn is_long_conn(&self) -> bool {
        self.is_aibot() && self.aibot_mode.as_deref() == Some("long_conn")
    }

    pub fn view(&self, public_base: &str) -> Value {
        let n = |s: &str| serde_json::from_str::<Vec<Value>>(s).map(|v| v.len()).unwrap_or(0);
        let cb_path = if self.is_aibot() { "cb/aibot" } else { "cb" };
        let mut v = json!({
            "id": self.id, "name": self.name, "kind": self.kind, "corp_id": self.corp_id, "agent_id": self.agent_id,
            "app_name": self.app_name, "status": self.status, "error_code": self.error_code,
            "owner_id": self.owner_id, "enabled": self.enabled, "last_verified_at": self.last_verified_at, "created_at": self.created_at,
            "scope": {"users": n(&self.allow_users), "departments": n(&self.allow_parties), "tags": n(&self.allow_tags)},
            "callback": {
                "configured": self.cb_token.is_some() && self.cb_aes_key_enc.is_some(),
                "url": format!("{}/{}/{}", public_base.trim_end_matches('/'), cb_path, self.id),
            },
            "event_webhook_url": self.hook_url,
        });
        if self.is_aibot() {
            v["aibot"] = json!({
                "mode": self.aibot_mode, "bot_id": self.bot_id, "conn_state": self.conn_state, "conn_since": self.conn_since,
                "last_ping_at": self.last_ping_at, "last_error": self.last_error, "welcome_text": self.welcome_text, "auto_stream": self.auto_stream, "sync_reply": self.sync_reply,
                "stream_placeholder": self.stream_placeholder,
            });
        }
        v
    }
}

pub async fn load(db: &Db, id: &str) -> Result<AppRow, ApiError> {
    db.one("SELECT * FROM apps WHERE id = ?", crate::p![id])
        .await?
        .map(|r| AppRow::from_row(&r))
        .ok_or_else(|| ApiError::not_found("应用"))
}

pub fn wecom_to_api(e: &ClientError, step: &str) -> ApiError {
    match e {
        ClientError::Wecom(w) => {
            let i = from_errcode(w.errcode);
            ApiError::new(400, i.code, i.message, i.fix).with_detail(json!({"errcode": w.errcode, "errmsg": w.errmsg, "step": step}))
        }
        ClientError::Network(m) => ApiError::new(502, "UPSTREAM_UNAVAILABLE", "调用企业微信超时或网络异常", "稍后重试").with_detail(json!({"step": step, "reason": m})),
    }
}

pub struct Verified {
    pub app_name: String,
    pub users: Vec<String>,
    pub parties: Vec<String>,
    pub tags: Vec<String>,
}

/// gettoken + agent/get: proves corpid/secret/agentid and reads the visible range.
pub async fn verify(client: &Client, corp_id: &str, agent_id: i64, secret: &str) -> Result<Verified, ApiError> {
    let (tok, _) = client.gettoken(corp_id, secret).await.map_err(|e| wecom_to_api(&e, "gettoken"))?;
    let ag = client.agent_get(&tok, agent_id).await.map_err(|e| wecom_to_api(&e, "agent/get"))?;
    let strs = |v: Option<&Value>, key: &str| -> Vec<String> {
        v.and_then(|x| x.get(key)).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("userid").or(Some(x)).and_then(|y| y.as_str().map(String::from).or_else(|| y.as_i64().map(|n| n.to_string())))).collect()).unwrap_or_default()
    };
    Ok(Verified {
        app_name: ag.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
        users: strs(ag.get("allow_userinfos"), "user"),
        parties: ag
            .get("allow_partys")
            .and_then(|x| x.get("partyid"))
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|x| x.as_i64().map(|n| n.to_string()).or_else(|| x.as_str().map(String::from)).unwrap_or_default()).collect())
            .unwrap_or_default(),
        tags: ag
            .get("allow_tags")
            .and_then(|x| x.get("tagid"))
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|x| x.as_i64().map(|n| n.to_string()).or_else(|| x.as_str().map(String::from)).unwrap_or_default()).collect())
            .unwrap_or_default(),
    })
}

pub async fn token(st: &St, app: &AppRow) -> Result<String, ClientError> {
    let secret = app.secret(st).map_err(|e| ClientError::Network(e.to_string()))?;
    let key = format!("{}:{}", app.id, secure::fingerprint(&secret));
    st.tokens.get(&st.client, &key, &app.corp_id, &secret).await
}

pub async fn invalidate(st: &St, app: &AppRow, bad: &str) {
    if let Ok(secret) = app.secret(st) {
        st.tokens.invalidate(&format!("{}:{}", app.id, secure::fingerprint(&secret)), bad).await;
    }
}

pub async fn audit(db: &Db, actor: &str, action: &str, target: &str) {
    let _ = db.exec("INSERT INTO audit_log (id, actor, action, target, created_at) VALUES (?, ?, ?, ?, ?)", crate::p![secure::new_id("aud"), actor, action, target, now_ms()]).await;
}


/// Only WeCom's own endpoint: stops the gateway being used to POST to arbitrary hosts.
pub fn valid_robot_url(base: Option<&str>, url: &str) -> bool {
    let prefix = format!("{}/webhook/send?key=", base.unwrap_or(wecom_client::DEFAULT_BASE).trim_end_matches('/'));
    match url.strip_prefix(prefix.as_str()) {
        Some(key) => (8..=64).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
        None => false,
    }
}

pub fn not_robot(app: &AppRow) -> Result<(), ApiError> {
    if app.kind == "robot" {
        return Err(ApiError::new(409, "NOT_SUPPORTED_FOR_ROBOT", "群机器人通道不支持这个操作", "群机器人只发不收，没有回调、验证和成员接口"));
    }
    if app.kind == "kf" {
        return Err(ApiError::new(409, "NOT_SUPPORTED_FOR_KF", "微信客服通道不支持这个操作", "客服通道用 /admin/v1/apps/{id}/kf/* 和 /v1/kf/send"));
    }
    if app.kind == "aibot" {
        return Err(ApiError::new(409, "NOT_SUPPORTED_FOR_AIBOT", "智能机器人通道不支持这个操作", "智能机器人没有 corp_id / secret / 成员接口；长连接看连接状态，URL 回调看回调配置"));
    }
    Ok(())
}
