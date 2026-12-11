use crate::{
    apps::{self, AppRow},
    db::{self, now_ms},
    errors::{from_errcode, lookup, ApiError},
    media, p, secure, St,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::any::AnyRow;
use std::{sync::atomic::Ordering, time::Duration};
use wecom_client::ClientError;

pub const MAX_TEXT_BYTES: usize = 2048;
pub const ROBOT_MARKDOWN_BYTES: usize = 4096;
pub const AIBOT_MARKDOWN_BYTES: usize = 20480;
pub const ROBOT_PER_MIN: usize = 20;
pub const TERMINAL: [&str; 4] = ["sent", "partial", "failed", "dead"];

fn dt() -> String {
    "text".into()
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct SendReq {
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub to_party: Vec<String>,
    #[serde(default)]
    pub to_tag: Vec<String>,
    #[serde(default = "dt")]
    pub r#type: String,
    pub content: Option<String>,
    pub media_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub btntxt: Option<String>,
    /// The object WeCom expects under the message type key, for news / mpnews / miniprogram_notice / template_card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Group robot text: userids / mobile numbers to @ (`@all` allowed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentioned_list: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentioned_mobile_list: Option<Vec<String>>,
    /// Smart robot: target of an active push, or the inbound event this message replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Self-built app message flags (defaults: safe 0, id translation off, duplicate check on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_id_trans: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_duplicate_check: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_check_interval: Option<i64>,
    /// Over-length text/markdown: split into several messages "(i/n)" instead of a 400.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<bool>,
    /// Send markdown content as plain text (strip the syntax) for channels where markdown does not render.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_to_text: Option<bool>,
    /// Per-app template name + variables, recipient group name(s) (comma separated), and the quiet-hours bypass.
    /// All four are resolved before queueing and never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vars: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urgent: Option<bool>,
    /// Set by quiet hours: do not send before this time (ms). Not part of the stored payload.
    #[serde(skip)]
    pub hold_until: Option<i64>,
}

/// Strip markdown syntax to readable plain text.
pub fn md_to_text(s: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut fence = false;
    for line in s.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            out.push(t.to_string());
            continue;
        }
        let mut l = t.trim_start_matches('>').trim_start().to_string();
        if l.starts_with('#') {
            l = l.trim_start_matches('#').trim_start().to_string();
        }
        if l.starts_with("- ") || l.starts_with("* ") {
            l = format!("\u{2022} {}", &l[2..]);
        }
        // [text](url) -> text (url)
        let mut r = String::new();
        let cs: Vec<char> = l.chars().collect();
        let mut i = 0;
        while i < cs.len() {
            if cs[i] == '[' {
                if let Some(c1) = cs[i..].iter().position(|&c| c == ']') {
                    let j = i + c1;
                    if j + 1 < cs.len() && cs[j + 1] == '(' {
                        if let Some(c2) = cs[j..].iter().position(|&c| c == ')') {
                            let text: String = cs[i + 1..j].iter().collect();
                            let url: String = cs[j + 2..j + c2].iter().collect();
                            r.push_str(&format!("{text} ({url})"));
                            i = j + c2 + 1;
                            continue;
                        }
                    }
                }
            }
            if cs[i] == '<' {
                // drop <font ...> / </font> style tags
                if let Some(c1) = cs[i..].iter().position(|&c| c == '>') {
                    let tag: String = cs[i + 1..i + c1].iter().collect();
                    if tag.starts_with("font") || tag.starts_with("/font") {
                        i += c1 + 1;
                        continue;
                    }
                }
            }
            r.push(cs[i]);
            i += 1;
        }
        let r = r.replace("**", "").replace("__", "").replace('`', "");
        out.push(r);
    }
    out.join("\n")
}

/// Split text into chunks of at most `limit` bytes, on line boundaries where possible, on char boundaries always.
pub fn split_text(s: &str, limit: usize) -> Vec<String> {
    let mut chunks: Vec<String> = vec![];
    let mut cur = String::new();
    let mut push_piece = |piece: &str, cur: &mut String, chunks: &mut Vec<String>| {
        if !cur.is_empty() && cur.len() + 1 + piece.len() > limit {
            chunks.push(std::mem::take(cur));
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(piece);
    };
    for line in s.split('\n') {
        if line.len() <= limit {
            push_piece(line, &mut cur, &mut chunks);
        } else {
            let mut rest = line;
            while !rest.is_empty() {
                let mut end = rest.len().min(limit);
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                let (a, b) = rest.split_at(end);
                push_piece(a, &mut cur, &mut chunks);
                chunks.push(std::mem::take(&mut cur));
                rest = b;
            }
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

/// Apply markdown_to_text and split. Returns one request, or several when the content had to be split.
pub fn prepare(app: &AppRow, mut req: SendReq) -> Vec<SendReq> {
    if req.markdown_to_text == Some(true) && req.r#type == "markdown" && req.content.is_some() && !app.is_aibot() {
        req.content = req.content.as_deref().map(md_to_text);
        req.r#type = "text".into();
    }
    req.markdown_to_text = None;
    let want_split = req.split == Some(true);
    req.split = None;
    if !want_split || !matches!(req.r#type.as_str(), "text" | "markdown") {
        return vec![req];
    }
    let limit = match (app.kind.as_str(), req.r#type.as_str()) {
        ("robot", "markdown") => ROBOT_MARKDOWN_BYTES,
        ("aibot", _) => AIBOT_MARKDOWN_BYTES,
        _ => MAX_TEXT_BYTES,
    };
    let c = match &req.content {
        Some(c) if c.len() > limit => c.clone(),
        _ => return vec![req],
    };
    let parts = split_text(&c, limit - 16);
    let n = parts.len();
    parts
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let mut r = req.clone();
            r.content = Some(format!("({}/{})\n{}", i + 1, n, p));
            r
        })
        .collect()
}

fn userid_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.@-".contains(c))
}

fn fr(msg: String, fix: &str) -> ApiError {
    ApiError::new(400, "FIELD_REQUIRED", msg, fix)
}

/// `articles` of news (1-8, title + url) or mpnews (1-8, title + thumb_media_id + content).
fn check_articles(ty: &str, data: &Value, required: &[&str]) -> Result<(), ApiError> {
    let arts = data.get("articles").and_then(Value::as_array).ok_or_else(|| fr(format!("{ty} 类型消息必须有 data.articles 数组"), "data: {\"articles\": [{...}]}"))?;
    if arts.is_empty() || arts.len() > 8 {
        return Err(ApiError::new(400, "INVALID_ARTICLES", format!("{ty} 的 articles 必须是 1 到 8 条，现在是 {}", arts.len()), "拆成多条消息发送"));
    }
    for (i, a) in arts.iter().enumerate() {
        for k in required {
            if a.get(*k).and_then(Value::as_str).map(|x| x.trim().is_empty()).unwrap_or(true) {
                return Err(ApiError::new(400, "INVALID_ARTICLES", format!("第 {} 条 article 缺少 {k}", i + 1), "").with_detail(json!({"index": i, "field": k})));
            }
        }
    }
    Ok(())
}

fn check_card(data: &Value, allowed: &[&str]) -> Result<(), ApiError> {
    let ct = data.get("card_type").and_then(Value::as_str).unwrap_or("");
    if !allowed.contains(&ct) {
        return Err(ApiError::new(400, "INVALID_CARD", format!("template_card 的 card_type 是 {ct:?}，这个通道只支持 {}", allowed.join(" / ")), "按企业微信「模板卡片消息」文档填写 data"));
    }
    Ok(())
}

fn need_data<'a>(r: &'a SendReq) -> Result<&'a Value, ApiError> {
    r.data.as_ref().filter(|d| d.is_object()).ok_or_else(|| fr(format!("{} 类型消息必须有 data 对象", r.r#type), "data 就是企业微信该消息类型下的那个 JSON 对象"))
}

impl SendReq {
    fn need(&self, o: &Option<String>, name: &str) -> Result<(), ApiError> {
        if o.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
            Err(fr(format!("{} 类型消息必须有 {name}", self.r#type), ""))
        } else {
            Ok(())
        }
    }

    fn text_len(&self, limit: usize) -> Result<(), ApiError> {
        self.need(&self.content, "content")?;
        let n = self.content.as_ref().unwrap().len();
        if n > limit {
            return Err(ApiError::new(400, "CONTENT_TOO_LONG", format!("content 为 {n} 字节，超过 {limit} 字节上限"), "拆成多条发送，或只推摘要并附详情链接；网关不会静默截断").with_detail(json!({"byte_len": n, "limit": limit})));
        }
        Ok(())
    }

    /// Validate the request for the channel it is going to. Robot and smart robot channels have no recipients.
    pub fn normalize(&mut self, app: &AppRow) -> Result<(), ApiError> {
        match app.kind.as_str() {
            "robot" => return self.normalize_robot(),
            "aibot" => return self.normalize_aibot(app),
            _ => {}
        }
        for v in [&mut self.to, &mut self.to_party, &mut self.to_tag] {
            let mut seen: Vec<String> = vec![];
            for x in v.iter() {
                let x = x.trim().to_string();
                if !x.is_empty() && !seen.contains(&x) {
                    seen.push(x);
                }
            }
            *v = seen;
        }
        if self.to.is_empty() && self.to_party.is_empty() && self.to_tag.is_empty() {
            return Err(ApiError::new(400, "INVALID_RECIPIENTS", "to / to_party / to_tag 至少要有一个接收对象", "填成员 userid 数组，或 [\"@all\"]"));
        }
        if self.to.iter().any(|x| x == "@all") && (self.to.len() > 1 || !self.to_party.is_empty() || !self.to_tag.is_empty()) {
            return Err(ApiError::new(400, "INVALID_RECIPIENTS", "@all 不能和其他接收对象一起用", "只发 [\"@all\"]，或列出具体对象"));
        }
        if self.to.len() > 1000 {
            return Err(ApiError::new(400, "TOO_MANY_RECIPIENTS", "一次最多发 1000 人", "拆成多条消息发送"));
        }
        let bad: Vec<&String> = self.to.iter().filter(|x| *x != "@all" && !userid_ok(x)).collect();
        if !bad.is_empty() {
            return Err(ApiError::new(400, "INVALID_RECIPIENTS", "userid 格式不对", "userid 只含字母、数字和 _ . @ -").with_detail(json!({"invalid_userids": bad})));
        }
        match self.r#type.as_str() {
            "text" | "markdown" => self.text_len(MAX_TEXT_BYTES)?,
            "textcard" => {
                self.need(&self.title, "title")?;
                self.need(&self.description, "description")?;
                self.need(&self.url, "url")?;
            }
            "image" | "voice" | "file" | "video" => self.need(&self.media_id, "media_id")?,
            "news" => check_articles("news", need_data(self)?, &["title"])?,
            "mpnews" => check_articles("mpnews", need_data(self)?, &["title", "thumb_media_id", "content"])?,
            "miniprogram_notice" => {
                let d = need_data(self)?;
                for k in ["appid", "title"] {
                    if d.get(k).and_then(Value::as_str).map(|x| x.is_empty()).unwrap_or(true) {
                        return Err(fr(format!("miniprogram_notice 的 data 缺少 {k}"), ""));
                    }
                }
            }
            "template_card" => check_card(need_data(self)?, &["text_notice", "news_notice", "button_interaction", "vote_interaction", "multiple_interaction"])?,
            _ => return Err(ApiError::bad("type 只能是 text / markdown / textcard / image / voice / video / file / news / mpnews / miniprogram_notice / template_card", "")),
        }
        Ok(())
    }

    fn normalize_robot(&mut self) -> Result<(), ApiError> {
        self.to = vec![];
        self.to_party = vec![];
        self.to_tag = vec![];
        match self.r#type.as_str() {
            "text" => self.text_len(MAX_TEXT_BYTES)?,
            "markdown" | "markdown_v2" => {
                self.text_len(ROBOT_MARKDOWN_BYTES)?;
                if self.r#type == "markdown_v2" && self.content.as_deref().unwrap_or("").contains("<@") {
                    return Err(ApiError::new(400, "UNSUPPORTED_SYNTAX", "markdown_v2 不支持 <@userid> 语法", "要 @ 成员请用 markdown 或 text 类型"));
                }
            }
            "image" | "file" | "voice" => self.need(&self.media_id, "media_id")?,
            "news" => check_articles("news", need_data(self)?, &["title", "url"])?,
            "template_card" => check_card(need_data(self)?, &["text_notice", "news_notice"])?,
            _ => return Err(ApiError::new(400, "UNSUPPORTED_FOR_ROBOT", "群机器人支持 text / markdown / markdown_v2 / image / news / file / voice / template_card", "其他类型请改用自建应用通道")),
        }
        if self.r#type != "text" && (self.mentioned_list.is_some() || self.mentioned_mobile_list.is_some()) {
            return Err(ApiError::bad("mentioned_list / mentioned_mobile_list 只对 text 类型有效", "markdown 请在 content 里写 <@userid>"));
        }
        Ok(())
    }

    fn normalize_aibot(&mut self, app: &AppRow) -> Result<(), ApiError> {
        self.to = vec![];
        self.to_party = vec![];
        self.to_tag = vec![];
        let t = self.r#type.clone();
        let long = app.is_long_conn();
        let reply = self.reply_to.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
        let allowed: &[&str] = if reply && long { &["markdown", "template_card", "image", "file", "voice", "video"] } else { &["markdown", "template_card"] };
        if !allowed.contains(&t.as_str()) {
            return Err(ApiError::new(400, "UNSUPPORTED_FOR_AIBOT", format!("智能机器人{}只支持 {}", if reply { "回复" } else { "主动推送" }, allowed.join(" / ")), "流式回复用 /v1/aibot/streams；图片 / 文件 / 语音 / 视频只能在长连接模式下作为回复发送"));
        }
        if !long && !reply {
            return Err(ApiError::new(400, "AIBOT_NO_ROUTE", "URL 回调模式不能主动推送", "用 reply_to 指定要回复的入站事件；主动推送需要长连接模式"));
        }
        if !reply {
            self.need(&self.chat_id, "chat_id")?;
            match self.chat_type.as_deref() {
                Some("single") | Some("group") => {}
                _ => return Err(fr("主动推送必须显式指定 chat_type（single 或 group）".into(), "single=单聊（chat_id 填 userid），group=群聊")),
            }
        }
        match t.as_str() {
            "markdown" => self.text_len(AIBOT_MARKDOWN_BYTES)?,
            "template_card" => check_card(need_data(self)?, &["text_notice", "news_notice", "button_interaction", "vote_interaction", "multiple_interaction"])?,
            _ => self.need(&self.media_id, "media_id")?,
        }
        Ok(())
    }
}

pub async fn enqueue(st: &St, app: &AppRow, key_id: Option<&str>, key_rate: Option<i64>, idem: Option<String>, mut req: SendReq) -> Result<(String, bool), ApiError> {
    req.normalize(app)?;
    if let Some(mid) = &req.media_id {
        let m = media::get(st, &app.id, mid).await?;
        let want = req.r#type.as_str();
        if db::s(&m, "kind") != want {
            return Err(ApiError::new(400, "MEDIA_KIND_MISMATCH", format!("媒体类型是 {}，消息类型是 {want}", db::s(&m, "kind")), "上传时指定与消息一致的 type"));
        }
    }
    if app.kind == "robot" {
        if let Some(mid) = &req.media_id {
            let m = media::get(st, &app.id, mid).await?;
            let (kind, size) = (db::s(&m, "kind"), db::i(&m, "size") as usize);
            if matches!(kind.as_str(), "image" | "voice") && size > 2 * media::MB {
                return Err(ApiError::new(413, "MEDIA_TOO_LARGE", format!("群机器人的{kind}不能超过 2MB，现在是 {size} 字节"), "压缩后重传（图片 jpg/png，语音 amr）").with_detail(json!({"size": size, "limit": 2 * media::MB})));
            }
            if kind == "image" {
                let mime = db::os(&m, "mime").unwrap_or_default().to_ascii_lowercase();
                if !(mime.contains("jpeg") || mime.contains("jpg") || mime.contains("png")) {
                    return Err(ApiError::new(400, "MEDIA_INVALID", "群机器人图片只支持 jpg / png", "换成 jpg 或 png 后重传"));
                }
            }
        }
    }
    let payload = serde_json::to_string(&req).map_err(ApiError::internal)?;
    let mut h = app.id.clone().into_bytes();
    h.extend(payload.as_bytes());
    let rh = secure::sha256(&h);
    if let Some(k) = &idem {
        if let Some(r) = st.db.one("SELECT id, request_hash FROM outbox WHERE app_id = ? AND idem_key = ?", p![&app.id, k]).await? {
            return replay(&r, &rh);
        }
    }
    // Per-key limit (persisted), then per-recipient limit (WeCom silently drops messages past ~30/min to one member).
    if let (Some(kid), Some(rate)) = (key_id, key_rate) {
        let n = st.db.count("SELECT COUNT(*) FROM outbox WHERE key_id = ? AND created_at > ?", p![kid, now_ms() - 60_000]).await?;
        if n >= rate {
            let mut e = ApiError::new(429, "RATE_LIMITED", format!("这把 Key 每分钟最多 {rate} 条"), "等 60 秒后重试，或调高这把 Key 的限额");
            e.retry_after = Some(60);
            return Err(e);
        }
    }
    if let Some(hot) = st.check_recipients(&app.id, &req.to) {
        let mut e = ApiError::new(429, "RECIPIENT_RATE_LIMITED", format!("同一接收人每分钟最多 {} 条", st.rt().recipient_limit_per_min), "企业微信会静默丢弃超频消息，网关提前拒绝。请合并消息或稍后再发").with_detail(json!({"recipients": hot}));
        e.retry_after = Some(60);
        return Err(e);
    }
    if app.kind == "robot" && !st.check_window(&format!("robot:{}", app.id), ROBOT_PER_MIN, 60) {
        let mut e = ApiError::new(429, "RECIPIENT_RATE_LIMITED", "群机器人每分钟最多发 20 条", "企业微信会丢弃超频消息，网关提前拒绝。合并消息或稍后再发");
        e.retry_after = Some(60);
        return Err(e);
    }
    if app.is_aibot() {
        crate::aibot::precheck(st, app, &req).await?;
    }
    let id = secure::new_id("msg");
    let now = now_ms();
    let n = st
        .db
        .exec(
            "INSERT INTO outbox (id, app_id, key_id, idem_key, request_hash, payload, state, attempts, max_attempts, next_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
            p![id.clone(), &app.id, key_id, idem.clone(), rh.clone(), payload, "queued", 0i64, st.cfg.max_attempts, req.hold_until.unwrap_or(now).max(now), now],
        )
        .await?;
    if n == 0 {
        if let Some(k) = &idem {
            if let Some(r) = st.db.one("SELECT id, request_hash FROM outbox WHERE app_id = ? AND idem_key = ?", p![&app.id, k]).await? {
                return replay(&r, &rh);
            }
        }
    }
    st.metrics.enqueued.fetch_add(1, Ordering::Relaxed);
    Ok((id, true))
}

fn replay(r: &AnyRow, rh: &[u8]) -> Result<(String, bool), ApiError> {
    if db::b(r, "request_hash") != rh {
        return Err(ApiError::new(409, "IDEMPOTENCY_KEY_REUSED", "这个 Idempotency-Key 已用于另一条不同的消息", "每条不同的消息用不同的 Idempotency-Key；只有重试同一条消息时才复用").with_detail(json!({"message_id": db::s(r, "id")})));
    }
    Ok((db::s(r, "id"), false))
}

pub async fn wait_terminal(st: &St, id: &str, secs: u64) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let r = st.db.one("SELECT state FROM outbox WHERE id = ?", p![id]).await?;
        let state = r.map(|r| db::s(&r, "state")).unwrap_or_default();
        if TERMINAL.contains(&state.as_str()) || tokio::time::Instant::now() >= deadline {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn view(st: &St, r: &AnyRow, with_attempts: bool) -> anyhow::Result<Value> {
    let id = db::s(r, "id");
    let payload: Value = serde_json::from_str(&db::s(r, "payload")).unwrap_or(Value::Null);
    let state = db::s(r, "state");
    let mut out = json!({
        "id": id, "app_id": db::s(r, "app_id"), "state": state, "attempts": db::i(r, "attempts"),
        "type": payload["type"], "to": payload["to"], "to_party": payload["to_party"], "to_tag": payload["to_tag"],
        "content": payload["content"], "media_id": payload["media_id"],
        "data": payload["data"], "chat_id": payload["chat_id"], "chat_type": payload["chat_type"], "reply_to": payload["reply_to"],
        "wecom_msgid": db::os(r, "wecom_msgid"), "recalled_at": db::oi(r, "recalled_at"),
        "invalid_recipients": serde_json::from_str::<Value>(&db::s(r, "invalid")).unwrap_or(json!([])),
        "idempotency_key": db::os(r, "idem_key"), "created_at": db::i(r, "created_at"), "sent_at": db::oi(r, "sent_at"),
    });
    if state == "queued" && db::i(r, "attempts") > 0 {
        out["next_attempt_at"] = json!(db::i(r, "next_at"));
    }
    if let Some(code) = db::os(r, "error_code") {
        if let Some(info) = lookup(&code) {
            out["error"] = json!({"code": info.code, "message": info.message, "fix": info.fix, "errcode": db::oi(r, "errcode"), "errmsg": db::os(r, "errmsg")});
        } else {
            out["error"] = json!({"code": code, "errcode": db::oi(r, "errcode"), "errmsg": db::os(r, "errmsg")});
        }
    }
    if with_attempts {
        let rows = st.db.all("SELECT * FROM attempt_log WHERE message_id = ? ORDER BY created_at, attempt_no", p![&id]).await?;
        out["attempt_log"] = Value::Array(rows.iter().map(|a| json!({"attempt": db::i(a, "attempt_no"), "errcode": db::oi(a, "errcode"), "errmsg": db::os(a, "errmsg"), "latency_ms": db::oi(a, "latency_ms"), "at": db::i(a, "created_at")})).collect());
    }
    Ok(out)
}

// ---------------------------------------------------------------- worker

async fn claim(st: &St) -> anyhow::Result<Option<AnyRow>> {
    let sql = format!(
        "UPDATE outbox SET state = 'sending', attempts = attempts + 1, lease_until = ? WHERE id = (SELECT id FROM outbox WHERE state = 'queued' AND next_at <= ? ORDER BY next_at LIMIT 1{}) AND state = 'queued' RETURNING *",
        st.db.skip_locked()
    );
    let now = now_ms();
    st.db.one(&sql, p![now + st.cfg.lease_secs * 1000, now]).await
}

pub async fn reap_expired(st: &St) -> anyhow::Result<u64> {
    st.db
        .exec(
            "UPDATE outbox SET state = CASE WHEN attempts >= max_attempts THEN 'dead' ELSE 'queued' END, next_at = ?, lease_until = NULL, error_code = 'WORKER_LEASE_EXPIRED', errcode = NULL, errmsg = 'worker lease expired' WHERE state = 'sending' AND lease_until < ?",
            p![now_ms(), now_ms()],
        )
        .await
}

pub enum SendErr {
    Client(ClientError),
    /// Permanent local failure: the message goes to `failed` with this platform error code.
    Local(&'static str, String),
    /// Transient local failure (e.g. the smart robot connection is down): retried with backoff.
    Retry(&'static str, String),
}
impl From<ClientError> for SendErr {
    fn from(e: ClientError) -> Self {
        SendErr::Client(e)
    }
}

async fn finish(st: &St, id: &str, attempt: i64, state: &str, code: Option<&str>, errcode: Option<i64>, errmsg: Option<String>, msgid: Option<String>, invalid: Vec<String>) {
    let sent = if state == "sent" || state == "partial" { Some(now_ms()) } else { None };
    db::note(st
        .db
        .exec(
            "UPDATE outbox SET state = ?, error_code = ?, errcode = ?, errmsg = ?, wecom_msgid = ?, invalid = ?, lease_until = NULL, sent_at = COALESCE(?, sent_at) WHERE id = ? AND state = 'sending' AND attempts = ?",
            p![state, code, errcode, errmsg, msgid, serde_json::to_string(&invalid).unwrap(), sent, id, attempt],
        )
        .await, "UPDATE outbox SET state = ?, error_code = ?, errcode = ?, er");
    match state {
        "sent" | "partial" => st.metrics.sent.fetch_add(1, Ordering::Relaxed),
        _ => st.metrics.failed.fetch_add(1, Ordering::Relaxed),
    };
    tracing::info!(message_id = id, state, attempt, "outbox finished");
}

/// ±20% jitter on a millisecond delay; 0 stays 0. Keeps retry workers from thundering in lockstep.
pub fn jitter_ms(base: i64) -> i64 {
    if base <= 0 {
        return base;
    }
    let f = rand::Rng::gen_range(&mut rand::thread_rng(), 0.8f64..1.2f64);
    ((base as f64) * f) as i64
}

async fn retry_later(st: &St, id: &str, attempt: i64, max: i64, code: &str, errcode: Option<i64>, errmsg: String) {
    if attempt >= max {
        finish(st, id, attempt, "dead", Some(code), errcode, Some(errmsg), None, vec![]).await;
        return;
    }
    let mut delay = st.cfg.backoff[((attempt - 1).max(0) as usize).min(st.cfg.backoff.len() - 1)];
    if errcode == Some(45009) {
        // Frequency limits reset on a slower clock than ordinary transient errors: wait the longest rung.
        delay = delay.max(*st.cfg.backoff.last().unwrap_or(&delay));
    }
    db::note(st
        .db
        .exec(
            "UPDATE outbox SET state = 'queued', lease_until = NULL, next_at = ?, error_code = ?, errcode = ?, errmsg = ? WHERE id = ? AND state = 'sending' AND attempts = ?",
            p![now_ms() + jitter_ms(delay * 1000), code, errcode, errmsg, id, attempt],
        )
        .await, "UPDATE outbox SET state = 'queued', lease_until = NULL, next");
    st.metrics.retried.fetch_add(1, Ordering::Relaxed);
}

async fn log_attempt(st: &St, id: &str, attempt: i64, errcode: Option<i64>, errmsg: &str, latency: i64) {
    db::note(st
        .db
        .exec("INSERT INTO attempt_log (id, message_id, attempt_no, errcode, errmsg, latency_ms, created_at) VALUES (?,?,?,?,?,?,?)", p![secure::new_id("att"), id, attempt, errcode, errmsg, latency, now_ms()])
        .await, "INSERT INTO attempt_log (id, message_id, attempt_no, errcode");
}

fn csv(v: &[String]) -> String {
    v.join("|")
}

pub async fn wecom_media_id(st: &St, app: &AppRow, token: &str, gateway_media_id: &str) -> Result<String, SendErr> {
    let m = st.db.one("SELECT * FROM media WHERE id = ? AND app_id = ?", p![gateway_media_id, &app.id]).await.map_err(|e| SendErr::Local("INTERNAL", e.to_string()))?;
    let m = m.ok_or_else(|| SendErr::Local("MEDIA_MISSING", "media row gone".into()))?;
    if let (Some(w), Some(exp)) = (db::os(&m, "wecom_media_id"), db::oi(&m, "wecom_expires_at")) {
        if exp > now_ms() {
            return Ok(w);
        }
    }
    let bytes = tokio::fs::read(db::s(&m, "path")).await.map_err(|_| SendErr::Local("MEDIA_MISSING", "local file missing".into()))?;
    let filename = db::os(&m, "filename").unwrap_or_else(|| "file".into());
    let mime = db::os(&m, "mime").unwrap_or_else(|| "application/octet-stream".into());
    let wid = st.client.media_upload(token, &db::s(&m, "kind"), &filename, &mime, bytes).await?;
    db::note(st
        .db
        .exec("UPDATE media SET wecom_media_id = ?, wecom_expires_at = ? WHERE id = ?", p![&wid, now_ms() + 3 * 86400 * 1000 - 3600 * 1000, gateway_media_id])
        .await, "UPDATE media SET wecom_media_id = ?, wecom_expires_at = ? WH");
    Ok(wid)
}

async fn build(st: &St, app: &AppRow, req: &SendReq, token: &str) -> Result<Value, SendErr> {
    let mut v = json!({
        "touser": csv(&req.to), "toparty": csv(&req.to_party), "totag": csv(&req.to_tag),
        "msgtype": req.r#type, "agentid": app.agent_id, "safe": req.safe.unwrap_or(0),
        "enable_id_trans": req.enable_id_trans.unwrap_or(0),
        "enable_duplicate_check": req.enable_duplicate_check.unwrap_or(1), "duplicate_check_interval": req.duplicate_check_interval.unwrap_or(st.cfg.duplicate_check_interval),
    });
    let t = req.r#type.as_str();
    match t {
        "text" | "markdown" => v[t] = json!({"content": req.content}),
        "textcard" => v[t] = json!({"title": req.title, "description": req.description, "url": req.url, "btntxt": req.btntxt.clone().unwrap_or_else(|| "详情".into())}),
        "news" | "miniprogram_notice" | "template_card" => v[t] = req.data.clone().unwrap_or(Value::Null),
        "mpnews" => {
            // thumb_media_id may be a gateway media id (med_...): upload it as WeCom media first.
            let mut d = req.data.clone().unwrap_or(Value::Null);
            if let Some(arts) = d.get_mut("articles").and_then(Value::as_array_mut) {
                for a in arts {
                    if let Some(th) = a.get("thumb_media_id").and_then(Value::as_str).filter(|x| x.starts_with("med_")).map(String::from) {
                        a["thumb_media_id"] = json!(wecom_media_id(st, app, token, &th).await?);
                    }
                }
            }
            v[t] = d;
        }
        _ => {
            let wid = wecom_media_id(st, app, token, req.media_id.as_deref().unwrap_or("")).await?;
            v[t] = if t == "video" { json!({"media_id": wid, "title": req.title, "description": req.description}) } else { json!({"media_id": wid}) };
        }
    }
    Ok(v)
}

async fn send_robot(st: &St, app: &AppRow, req: &SendReq) -> Result<Value, SendErr> {
    use base64::Engine;
    use md5::{Digest, Md5};
    let local = |m: String| SendErr::Local("INTERNAL", m);
    let url = app.secret(st).map_err(|e| local(e.to_string()))?;
    let t = req.r#type.as_str();
    let payload = match t {
        "text" => {
            let mut o = json!({"content": req.content});
            if let Some(l) = &req.mentioned_list {
                o["mentioned_list"] = json!(l);
            }
            if let Some(l) = &req.mentioned_mobile_list {
                o["mentioned_mobile_list"] = json!(l);
            }
            json!({"msgtype": "text", "text": o})
        }
        "markdown" | "markdown_v2" => json!({"msgtype": t, t: {"content": req.content}}),
        "news" => json!({"msgtype": "news", "news": req.data}),
        "template_card" => json!({"msgtype": "template_card", "template_card": req.data}),
        "image" => {
            let m = media::get(st, &app.id, req.media_id.as_deref().unwrap_or("")).await.map_err(|e| SendErr::Local("MEDIA_MISSING", e.message))?;
            let bytes = tokio::fs::read(db::s(&m, "path")).await.map_err(|_| SendErr::Local("MEDIA_MISSING", "local file missing".into()))?;
            json!({"msgtype": "image", "image": {"base64": base64::engine::general_purpose::STANDARD.encode(&bytes), "md5": hex::encode(Md5::digest(&bytes))}})
        }
        _ => {
            // file / voice: robot-only media_id from the webhook's upload_media, cached for 3 days.
            let gid = req.media_id.as_deref().unwrap_or("");
            let m = st.db.one("SELECT * FROM media WHERE id = ? AND app_id = ?", p![gid, &app.id]).await.map_err(|e| local(e.to_string()))?.ok_or_else(|| SendErr::Local("MEDIA_MISSING", "media row gone".into()))?;
            let cached = match (db::os(&m, "wecom_media_id"), db::oi(&m, "wecom_expires_at")) {
                (Some(w), Some(exp)) if exp > now_ms() => Some(w),
                _ => None,
            };
            let wid = match cached {
                Some(w) => w,
                None => {
                    let bytes = tokio::fs::read(db::s(&m, "path")).await.map_err(|_| SendErr::Local("MEDIA_MISSING", "local file missing".into()))?;
                    if bytes.len() <= 5 {
                        return Err(SendErr::Local("MEDIA_INVALID", "上传到企业微信的文件必须大于 5 字节".into()));
                    }
                    let w = st.client.webhook_upload(&url, t, &db::os(&m, "filename").unwrap_or_else(|| "file".into()), &db::os(&m, "mime").unwrap_or_else(|| "application/octet-stream".into()), bytes).await?;
                    db::note(st.db.exec("UPDATE media SET wecom_media_id = ?, wecom_expires_at = ? WHERE id = ?", p![&w, now_ms() + 3 * 86400 * 1000 - 3600 * 1000, gid]).await, "UPDATE media SET wecom_media_id = ?, wecom_expires_at = ? WH");
                    w
                }
            };
            json!({"msgtype": t, t: {"media_id": wid}})
        }
    };
    st.client.webhook_send(&url, &payload).await.map_err(SendErr::from)
}

async fn attempt_send(st: &St, id: &str, attempt: i64, app: &AppRow, req: &SendReq) -> Result<Value, SendErr> {
    if app.kind == "robot" {
        return send_robot(st, app, req).await;
    }
    if app.is_aibot() {
        return crate::aibot::send(st, app, req).await;
    }
    let mut token = apps::token(st, app).await?;
    for round in 0..2 {
        let r = async {
            let payload = build(st, app, req, &token).await?;
            st.client.message_send(&token, &payload).await.map_err(SendErr::from)
        }
        .await;
        match r {
            Err(SendErr::Client(ClientError::Wecom(e))) if round == 0 && (e.errcode == 40014 || e.errcode == 42001) => {
                // Token died early: drop exactly that token, fetch a fresh one, retry once right away.
                log_attempt(st, id, attempt, Some(e.errcode), &e.errmsg, 0).await;
                apps::invalidate(st, app, &token).await;
                token = apps::token(st, app).await?;
            }
            other => return other,
        }
    }
    unreachable!()
}

fn split(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(Value::as_str).unwrap_or("").split('|').filter(|s| !s.is_empty()).map(String::from).collect()
}

async fn process(st: &St, row: AnyRow) {
    let id = db::s(&row, "id");
    let attempt = db::i(&row, "attempts");
    let max = db::i(&row, "max_attempts");
    let app = match apps::load(&st.db, &db::s(&row, "app_id")).await {
        Ok(a) if a.enabled && a.status == "active" => a,
        _ => return finish(st, &id, attempt, "failed", Some("APP_INVALID"), None, Some("app not active".into()), None, vec![]).await,
    };
    let req: SendReq = match serde_json::from_str(&db::s(&row, "payload")) {
        Ok(r) => r,
        Err(e) => return finish(st, &id, attempt, "failed", Some("INTERNAL"), None, Some(e.to_string()), None, vec![]).await,
    };
    let t0 = std::time::Instant::now();
    let res = attempt_send(st, &id, attempt, &app, &req).await;
    let lat = t0.elapsed().as_millis() as i64;
    match res {
        Ok(data) => {
            log_attempt(st, &id, attempt, Some(0), data.get("errmsg").and_then(Value::as_str).unwrap_or("ok"), lat).await;
            if app.error_code.as_deref() == Some("IP_NOT_TRUSTED") {
                // Egress IP was untrusted and now works: the operator fixed it in the WeCom console.
                db::note(st.db.exec("UPDATE apps SET error_code = NULL WHERE id = ?", p![&app.id]).await, "UPDATE apps SET error_code = NULL WHERE id = ?");
            }
            let mut invalid = split(&data, "invaliduser");
            invalid.extend(split(&data, "unlicenseduser"));
            let msgid = data.get("msgid").and_then(Value::as_str).map(String::from);
            if invalid.is_empty() {
                finish(st, &id, attempt, "sent", None, None, None, msgid, vec![]).await
            } else {
                finish(st, &id, attempt, "partial", Some("PARTIAL_DELIVERED"), Some(0), Some(format!("invaliduser: {}", invalid.join("|"))), msgid, invalid).await
            }
        }
        Err(SendErr::Local(code, msg)) => {
            log_attempt(st, &id, attempt, None, &msg, lat).await;
            finish(st, &id, attempt, "failed", Some(code), None, Some(msg), None, vec![]).await
        }
        Err(SendErr::Retry(code, msg)) => {
            log_attempt(st, &id, attempt, None, &msg, lat).await;
            retry_later(st, &id, attempt, max, code, None, msg).await
        }
        Err(SendErr::Client(ClientError::Network(m))) => {
            log_attempt(st, &id, attempt, None, &format!("network: {m}"), lat).await;
            retry_later(st, &id, attempt, max, "UPSTREAM_UNAVAILABLE", None, m).await
        }
        Err(SendErr::Client(ClientError::Wecom(e))) => {
            log_attempt(st, &id, attempt, Some(e.errcode), &e.errmsg, lat).await;
            let info = from_errcode(e.errcode);
            if info.invalidates_app {
                db::note(st.db.exec("UPDATE apps SET status = 'invalid', error_code = ? WHERE id = ?", p![info.code, &app.id]).await, "UPDATE apps SET status = 'invalid', error_code = ? WHERE id ");
            } else if e.errcode == 60020 {
                // Egress IP is not in the app's trusted list. Mark the app so the console can banner
                // it, and tell superadmins (best effort: the notify path needs the same trusted IP).
                if app.error_code.as_deref() != Some("IP_NOT_TRUSTED") {
                    db::note(st.db.exec("UPDATE apps SET error_code = 'IP_NOT_TRUSTED' WHERE id = ?", p![&app.id]).await, "UPDATE apps SET error_code = 'IP_NOT_TRUSTED' WHERE id = ?");
                    let st2 = st.clone();
                    tokio::spawn(async move { crate::wecom_login::notify_ip_untrusted(&st2).await; });
                }
            }
            if info.permanent {
                let invalid = if e.errcode == 81013 { req.to.clone() } else { vec![] };
                finish(st, &id, attempt, "failed", Some(info.code), Some(e.errcode), Some(e.errmsg), None, invalid).await
            } else {
                retry_later(st, &id, attempt, max, info.code, Some(e.errcode), e.errmsg).await
            }
        }
    }
}

pub async fn run_once(st: &St) -> bool {
    match claim(st).await {
        Ok(Some(row)) => {
            process(st, row).await;
            true
        }
        Ok(None) => false,
        Err(e) => {
            tracing::error!("claim failed: {e}");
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

pub async fn reaper_loop(st: St) {
    loop {
        if let Err(e) = reap_expired(&st).await {
            tracing::error!("reaper: {e}");
        }
        if let Err(e) = crate::inbox::reap_expired(&st).await {
            tracing::error!("inbox reaper: {e}");
        }
        tokio::time::sleep(Duration::from_secs((st.cfg.lease_secs / 4).max(1) as u64)).await;
    }
}

#[cfg(test)]
mod split_tests {
    use super::*;
    #[test]
    fn md_strips() {
        let t = md_to_text("# Title\n**bold** and `code`\n- item\n[a](http://x.y)\n```\n**keep**\n```");
        assert_eq!(t, "Title\nbold and code\n\u{2022} item\na (http://x.y)\n**keep**");
    }
    #[test]
    fn split_respects_limit_and_chars() {
        let s = "\u{4e2d}".repeat(2000);
        let parts = split_text(&s, 1000);
        assert!(parts.iter().all(|p| p.len() <= 1000));
        assert_eq!(parts.concat(), s);
        let t = split_text("a\nb\nc", 3);
        assert_eq!(t, vec!["a\nb", "c"]);
    }
}
