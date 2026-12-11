//! One catalogue of upstream WeCom errcodes and platform errors, each with a `fix` the caller can act on.

use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{json, Value};

pub struct ErrInfo {
    pub code: &'static str,
    pub message: &'static str,
    pub fix: &'static str,
    pub permanent: bool,
    pub invalidates_app: bool,
}

const fn e(code: &'static str, message: &'static str, fix: &'static str, permanent: bool, inv: bool) -> ErrInfo {
    ErrInfo { code, message, fix, permanent, invalidates_app: inv }
}

pub static UNKNOWN: ErrInfo = e("UPSTREAM_ERROR", "企业微信返回了未识别的错误", "查看 errcode 和 errmsg；可到 https://open.work.weixin.qq.com/devtool/query 查询", true, false);
static BUSY: ErrInfo = e("UPSTREAM_BUSY", "企业微信系统繁忙", "网关会自动退避重试，无需处理", false, false);
static SECRET: ErrInfo = e("INVALID_SECRET", "Secret 不对或已被重置", "应用管理 → 打开该应用 → Secret「查看」，复制完整的值后重新验证应用", true, true);
static CORPID: ErrInfo = e("INVALID_CORPID", "企业 ID 不对", "管理后台 → 我的企业 → 企业信息，页面最底部的「企业ID」", true, true);
static AGENTID: ErrInfo = e("INVALID_AGENTID", "AgentId 不属于该企业", "应用管理 → 打开该应用，页面上方的「AgentId」", true, true);
static TOKEN_BAD: ErrInfo = e("TOKEN_INVALID", "access_token 无效", "网关会自动重新获取 token", false, false);
static TOKEN_EXP: ErrInfo = e("TOKEN_EXPIRED", "access_token 已过期", "网关会自动重新获取 token", false, false);
static RATE: ErrInfo = e("UPSTREAM_RATE_LIMITED", "企业微信接口频率超限", "网关会自动退避重试，无需处理", false, false);
static IP: ErrInfo = e("IP_NOT_TRUSTED", "网关出口 IP 不在该应用的企业可信 IP 中", "应用管理 → 打开该应用 → 企业可信 IP，加入网关出口 IP", true, false);
static SCOPE: ErrInfo = e("RECIPIENT_NOT_IN_SCOPE", "接收人都不在应用可见范围内", "应用管理 → 打开该应用 → 可见范围，把这些成员加进去", true, false);
static WEBHOOK: ErrInfo = e("INVALID_WEBHOOK", "群机器人 Webhook 地址无效", "在群聊 → 群机器人 里重新复制 Webhook 地址，然后重建通道", true, true);
static MEDIA_BAD: ErrInfo = e("MEDIA_INVALID", "媒体文件不符合企业微信要求（类型/大小/格式）", "图片 jpg/png ≤10MB，语音 amr ≤2MB，视频 mp4 ≤10MB，文件 ≤20MB", true, false);
static MEDIA_GONE: ErrInfo = e("MEDIA_EXPIRED", "企业微信上的临时媒体已过期（3 天）", "网关会重新上传；如果本地文件也已清理，请重新上传媒体", true, false);

pub fn from_errcode(code: i64) -> &'static ErrInfo {
    match code {
        -1 => &BUSY,
        40001 => &SECRET,
        40013 => &CORPID,
        40056 => &AGENTID,
        40014 => &TOKEN_BAD,
        42001 => &TOKEN_EXP,
        45009 => &RATE,
        60020 => &IP,
        93000 => &WEBHOOK,
        81013 => &SCOPE,
        40004 | 40005 | 40006 | 40007 | 45001 | 45002 | 45003 => &MEDIA_BAD,
        _ => &UNKNOWN,
    }
}

pub fn platform(code: &str) -> Option<ErrInfo> {
    Some(match code {
        "UPSTREAM_UNAVAILABLE" => e("UPSTREAM_UNAVAILABLE", "调用企业微信超时或网络异常", "网关会自动重试；已开启企业微信重复消息检查，重试不会让对方收到两条", false, false),
        "WORKER_LEASE_EXPIRED" => e("WORKER_LEASE_EXPIRED", "发送进程中断，消息已重新排队", "网关会自动重试，无需处理", false, false),
        "PARTIAL_DELIVERED" => e("PARTIAL_DELIVERED", "部分接收人不在应用可见范围内，其余已送达", "应用管理 → 打开该应用 → 可见范围，把未送达的成员加进去", true, false),
        "APP_INVALID" => e("APP_INVALID", "应用凭据已失效或已停用", "更新应用凭据后调用 verify 重新验证", true, false),
        "MEDIA_MISSING" => e("MEDIA_MISSING", "本地媒体文件不存在或已被清理", "重新上传媒体后再发送", true, false),
        "AIBOT_NOT_CONNECTED" => e("AIBOT_NOT_CONNECTED", "智能机器人长连接当前未连上", "网关会自动重连并重试；一直不通就看应用详情里的连接状态和最近错误", false, false),
        "AIBOT_KICKED" => e("AIBOT_KICKED", "该机器人在别处也建立了长连接，被挤下线", "同一个机器人同一时间只能有一条长连接；关掉另一处（比如另一台网关或本地调试）后在控制台点「重连」", true, false),
        "AIBOT_AUTH_FAILED" => e("AIBOT_AUTH_FAILED", "长连接订阅被拒绝：BotID 或 Secret 不对", "企业微信后台 → 智能机器人 → API 模式选「长连接」→ 复制 BotID 和 Secret，更新应用后点「重连」", true, false),
        "AIBOT_CTX_EXPIRED" => e("AIBOT_CTX_EXPIRED", "这条消息的回复窗口已过（长连接 24 小时，response_url 1 小时）", "改用主动推送（chat_id + chat_type），或等用户再发一条消息", true, false),
        "AIBOT_RESPONSE_URL_USED" => e("AIBOT_RESPONSE_URL_USED", "这条消息的 response_url 已经用过了（只能调用一次）", "用户再发一条消息会拿到新的 response_url；需要多次回复请开启 auto_stream 用流式", true, false),
        "AIBOT_RATE_LIMIT" => e("AIBOT_RATE_LIMIT", "同一会话发送过快（30 条/分钟，1000 条/小时）", "合并消息或稍后再发；网关不会静默丢弃", false, false),
        "AIBOT_STREAM_TIMEOUT" => e("AIBOT_STREAM_TIMEOUT", "流式消息已超时自动结束（长连接 10 分钟，URL 回调 6 分钟）", "重新发起一条流式回复", true, false),
        "AIBOT_NO_ROUTE" => e("AIBOT_NO_ROUTE", "这个智能机器人模式下没有可用的发送通道", "URL 回调模式只能用 reply_to 回复（response_url 或流式）；主动推送需要长连接模式", true, false),
        "AIBOT_UPSTREAM" => e("AIBOT_UPSTREAM", "企业微信智能机器人拒绝了这条命令", "看 errcode / errmsg", true, false),
        "INTERNAL" => e("INTERNAL", "网关内部错误", "查看网关日志", true, false),
        _ => return None,
    })
}

pub fn lookup(code: &str) -> Option<ErrInfo> {
    for c in [-1i64, 40001, 40013, 40056, 40014, 42001, 45009, 60020, 81013, 40004, 93000] {
        let i = from_errcode(c);
        if i.code == code {
            return Some(e(i.code, i.message, i.fix, i.permanent, i.invalidates_app));
        }
    }
    if code == UNKNOWN.code {
        return Some(e(UNKNOWN.code, UNKNOWN.message, UNKNOWN.fix, true, false));
    }
    if code == MEDIA_GONE.code {
        return Some(e(MEDIA_GONE.code, MEDIA_GONE.message, MEDIA_GONE.fix, true, false));
    }
    platform(code)
}

#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub fix: Option<String>,
    pub detail: Option<Value>,
    pub retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: u16, code: &str, message: impl Into<String>, fix: &str) -> Self {
        Self { status, code: code.into(), message: message.into(), fix: if fix.is_empty() { None } else { Some(fix.into()) }, detail: None, retry_after: None }
    }
    pub fn with_detail(mut self, d: Value) -> Self {
        self.detail = Some(d);
        self
    }
    pub fn unauthorized() -> Self {
        Self::new(401, "UNAUTHORIZED", "缺少或无效的凭证", "在请求头加 Authorization: Bearer <key>")
    }
    pub fn not_found(what: &str) -> Self {
        Self::new(404, "NOT_FOUND", format!("{what}不存在"), "")
    }
    pub fn bad(msg: impl Into<String>, fix: &str) -> Self {
        Self::new(400, "BAD_REQUEST", msg, fix)
    }
    pub fn internal(err: impl std::fmt::Display) -> Self {
        tracing::error!("internal error: {err}");
        Self::new(500, "INTERNAL", "网关内部错误", "查看网关日志")
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError::internal(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut err = json!({"code": self.code, "message": self.message});
        if let Some(d) = self.detail {
            err["detail"] = d;
        }
        if let Some(f) = self.fix {
            err["fix"] = Value::String(f);
        }
        let mut resp = (StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), axum::Json(json!({"error": err}))).into_response();
        if let Some(r) = self.retry_after {
            resp.headers_mut().insert(header::RETRY_AFTER, r.to_string().parse().unwrap());
        }
        resp
    }
}
