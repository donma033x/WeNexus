//! Thin WeCom (qyapi.weixin.qq.com) client. Base URL is injectable for tests.
//! Never put request URLs into errors: gettoken carries the secret in its query string.

use serde_json::{json, Value};
use std::time::Duration;

pub const DEFAULT_BASE: &str = "https://qyapi.weixin.qq.com/cgi-bin";

#[derive(Debug, Clone)]
pub struct WecomError {
    pub errcode: i64,
    pub errmsg: String,
    pub context: &'static str,
    pub data: Value,
}

#[derive(Debug, Clone)]
pub enum ClientError {
    Wecom(WecomError),
    /// Timeout / connection failure / garbage: the request may or may not have reached WeCom.
    Network(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Wecom(e) => write!(f, "{}: errcode={} {}", e.context, e.errcode, e.errmsg),
            ClientError::Network(s) => write!(f, "network: {s}"),
        }
    }
}
impl std::error::Error for ClientError {}

pub struct Downloaded {
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
    pub filename: Option<String>,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
}

fn net(e: reqwest::Error) -> ClientError {
    let e = e.without_url();
    ClientError::Network(if e.is_timeout() { "timeout".into() } else { e.to_string() })
}

fn check(ctx: &'static str, v: Value) -> Result<Value, ClientError> {
    match v.get("errcode").and_then(Value::as_i64) {
        None | Some(0) => Ok(v),
        Some(code) => Err(ClientError::Wecom(WecomError {
            errcode: code,
            errmsg: v.get("errmsg").and_then(Value::as_str).unwrap_or("").to_string(),
            context: ctx,
            data: v,
        })),
    }
}

impl Client {
    pub fn new(base: Option<&str>, timeout: Duration) -> Self {
        let http = reqwest::Client::builder().timeout(timeout).build().expect("http client");
        Self { http, base: base.unwrap_or(DEFAULT_BASE).trim_end_matches('/').to_string() }
    }

    async fn json(&self, ctx: &'static str, rb: reqwest::RequestBuilder) -> Result<Value, ClientError> {
        let resp = rb.send().await.map_err(net)?;
        if !resp.status().is_success() {
            return Err(ClientError::Network(format!("HTTP {}", resp.status().as_u16())));
        }
        let v: Value = resp.json().await.map_err(|_| ClientError::Network("invalid JSON from upstream".into()))?;
        check(ctx, v)
    }

    /// Returns (access_token, expires_in seconds).
    pub async fn gettoken(&self, corpid: &str, secret: &str) -> Result<(String, u64), ClientError> {
        let v = self
            .json(
                "gettoken",
                self.http.get(format!("{}/gettoken", self.base)).query(&[("corpid", corpid), ("corpsecret", secret)]),
            )
            .await?;
        let t = v.get("access_token").and_then(Value::as_str).ok_or_else(|| ClientError::Network("no access_token".into()))?;
        Ok((t.to_string(), v.get("expires_in").and_then(Value::as_u64).unwrap_or(7200)))
    }

    pub async fn agent_get(&self, token: &str, agent_id: i64) -> Result<Value, ClientError> {
        self.json(
            "agent/get",
            self.http
                .get(format!("{}/agent/get", self.base))
                .query(&[("access_token", token), ("agentid", &agent_id.to_string())]),
        )
        .await
    }

    /// All apps of the corp (agent/list).
    pub async fn agent_list(&self, token: &str) -> Result<Value, ClientError> {
        self.json("agent/list", self.http.get(format!("{}/agent/list", self.base)).query(&[("access_token", token)])).await
    }

    /// Scan-login: exchange the one-time login code for the member's userid.
    pub async fn auth_getuserinfo(&self, token: &str, code: &str) -> Result<Value, ClientError> {
        self.json("auth/getuserinfo", self.http.get(format!("{}/auth/getuserinfo", self.base)).query(&[("access_token", token), ("code", code)])).await
    }

    pub async fn user_get(&self, token: &str, userid: &str) -> Result<Value, ClientError> {
        self.json("user/get", self.http.get(format!("{}/user/get", self.base)).query(&[("access_token", token), ("userid", userid)])).await
    }

    pub async fn user_simplelist(&self, token: &str, department_id: &str) -> Result<Value, ClientError> {
        self.json(
            "user/simplelist",
            self.http
                .get(format!("{}/user/simplelist", self.base))
                .query(&[("access_token", token), ("department_id", department_id), ("fetch_child", "1")]),
        )
        .await
    }

    /// Group robot webhook. The URL carries the robot key: it is never logged or put into errors.
    pub async fn webhook_send(&self, url: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json("webhook/send", self.http.post(url).json(payload)).await
    }

    /// Group robot file upload: `webhook/send?key=K` -> `webhook/upload_media?key=K&type=T`. `kind` is file | voice.
    /// Returns the robot-only media_id (valid 3 days).
    pub async fn webhook_upload(&self, hook_url: &str, kind: &str, filename: &str, mime: &str, bytes: Vec<u8>) -> Result<String, ClientError> {
        let url = hook_url.replacen("/webhook/send?", "/webhook/upload_media?", 1);
        let part = reqwest::multipart::Part::bytes(bytes).file_name(filename.to_string()).mime_str(mime).map_err(|e| ClientError::Network(e.to_string()))?;
        let form = reqwest::multipart::Form::new().part("media", part);
        let v = self.json("webhook/upload_media", self.http.post(url).query(&[("type", kind)]).multipart(form)).await?;
        v.get("media_id").and_then(Value::as_str).map(str::to_string).ok_or_else(|| ClientError::Network("no media_id".into()))
    }

    /// Smart robot URL mode: active reply through a one-shot `response_url` (valid 1 hour, one call).
    pub async fn post_response_url(&self, url: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json("aibot/response", self.http.post(url).json(payload)).await
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub async fn message_send(&self, token: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json(
            "message/send",
            self.http.post(format!("{}/message/send", self.base)).query(&[("access_token", token)]).json(payload),
        )
        .await
    }

    /// WeChat Customer Service (kf) POST helper; `path` is the part after the API base, e.g. "kf/sync_msg".
    pub async fn kf_post(&self, ctx: &'static str, path: &str, token: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json(ctx, self.http.post(format!("{}/{}", self.base, path)).query(&[("access_token", token)]).json(payload)).await
    }

    /// Create or replace the app custom menu (menu/create). Body per WeCom docs: {"button": [...]}.
    pub async fn menu_create(&self, token: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json(
            "menu/create",
            self.http.post(format!("{}/menu/create", self.base)).query(&[("access_token", token)]).json(payload),
        )
        .await
    }

    /// Fetch the app current custom menu (menu/get).
    pub async fn menu_get(&self, token: &str) -> Result<Value, ClientError> {
        self.json("menu/get", self.http.get(format!("{}/menu/get", self.base)).query(&[("access_token", token)])).await
    }

    /// Delete the app custom menu (menu/delete).
    pub async fn menu_delete(&self, token: &str) -> Result<Value, ClientError> {
        self.json("menu/delete", self.http.get(format!("{}/menu/delete", self.base)).query(&[("access_token", token)])).await
    }

    /// Recall an app message within 24 hours of sending, by its WeCom msgid.
    pub async fn message_recall(&self, token: &str, msgid: &str) -> Result<Value, ClientError> {
        self.json(
            "message/recall",
            self.http.post(format!("{}/message/recall", self.base)).query(&[("access_token", token)]).json(&json!({"msgid": msgid})),
        )
        .await
    }

    /// Replace the card on a previously sent app message. Caller supplies response_code + new card.
    pub async fn update_template_card(&self, token: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json(
            "message/update_template_card",
            self.http.post(format!("{}/message/update_template_card", self.base)).query(&[("access_token", token)]).json(payload),
        )
        .await
    }

    /// Update the app's own profile in WeCom (name / description / logo / visibility).
    pub async fn agent_set(&self, token: &str, payload: &Value) -> Result<Value, ClientError> {
        self.json("agent/set", self.http.post(format!("{}/agent/set", self.base)).query(&[("access_token", token)]).json(payload)).await
    }

    /// WeCom's callback egress IPs (what our /cb endpoints should see as source).
    pub async fn get_callback_ip(&self, token: &str) -> Result<Value, ClientError> {
        self.json("getcallbackip", self.http.get(format!("{}/getcallbackip", self.base)).query(&[("access_token", token)])).await
    }

    /// WeCom's API egress IPs (informational).
    pub async fn get_api_domain_ip(&self, token: &str) -> Result<Value, ClientError> {
        self.json("get_api_domain_ip", self.http.get(format!("{}/get_api_domain_ip", self.base)).query(&[("access_token", token)])).await
    }

    /// Upload a temporary media file. `kind` is image | voice | video | file. Returns WeCom media_id.
    pub async fn media_upload(
        &self,
        token: &str,
        kind: &str,
        filename: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<String, ClientError> {
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(filename.to_string())
            .mime_str(mime)
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let form = reqwest::multipart::Form::new().part("media", part);
        let v = self
            .json(
                "media/upload",
                self.http
                    .post(format!("{}/media/upload", self.base))
                    .query(&[("access_token", token), ("type", kind)])
                    .multipart(form),
            )
            .await?;
        v.get("media_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ClientError::Network("no media_id".into()))
    }

    /// Download a temporary media file. WeCom answers errors as JSON with HTTP 200.
    pub async fn media_get(&self, token: &str, media_id: &str) -> Result<Downloaded, ClientError> {
        let resp = self
            .http
            .get(format!("{}/media/get", self.base))
            .query(&[("access_token", token), ("media_id", media_id)])
            .send()
            .await
            .map_err(net)?;
        if !resp.status().is_success() {
            return Err(ClientError::Network(format!("HTTP {}", resp.status().as_u16())));
        }
        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_string);
        let filename = resp
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_filename);
        let bytes = resp.bytes().await.map_err(net)?.to_vec();
        if ct.as_deref().map(|c| c.contains("json")).unwrap_or(false) || ct.as_deref().map(|c| c.starts_with("text/plain")).unwrap_or(false) {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                check("media/get", v)?;
            }
        }
        Ok(Downloaded { bytes, content_type: ct, filename })
    }
}

fn parse_filename(cd: &str) -> Option<String> {
    let idx = cd.find("filename=")?;
    let rest = cd[idx + 9..].trim();
    let name = rest.trim_start_matches('"');
    let name = name.split(['"', ';']).next()?;
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_filename;
    #[test]
    fn filename_parsing() {
        assert_eq!(parse_filename("attachment; filename=\"a b.png\"").as_deref(), Some("a b.png"));
        assert_eq!(parse_filename("attachment; filename=x.amr").as_deref(), Some("x.amr"));
        assert_eq!(parse_filename("inline"), None);
    }
}
