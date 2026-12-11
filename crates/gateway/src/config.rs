use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone)]
pub struct OidcCfg {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_url: String,
    pub scopes: Vec<String>,
    pub provider_name: String,
    pub allowed_domains: Vec<String>,
    pub admin_emails: Vec<String>,
    pub auto_create: bool,
    pub link_by_email: bool,
}

#[derive(Clone)]
pub struct Config {
    pub oidc: Option<OidcCfg>,
    pub local_login_enabled: bool,
    pub allow_registration: bool,
    pub listen: String,
    pub database_url: String,
    pub admin_token: String,
    pub master_keys: BTreeMap<i64, [u8; 32]>,
    pub media_dir: PathBuf,
    pub media_retention_secs: i64,
    pub retention_secs: i64,
    pub wecom_base: Option<String>,
    pub wecom_timeout_secs: u64,
    pub workers: usize,
    pub lease_secs: i64,
    pub max_attempts: i64,
    pub backoff: Vec<i64>,
    pub recipient_limit_per_min: usize,
    pub duplicate_check_interval: i64,
    pub sync_wait_max_secs: u64,
    pub hook_max_attempts: i64,
    pub hook_backoff: Vec<i64>,
    pub poll_ms: u64,
    pub public_base: String,
    /// Smart robot long connection (WebSocket) endpoint and timings.
    pub aibot_ws_url: String,
    pub aibot_ping_secs: u64,
    pub aibot_resp_timeout_secs: u64,
    pub aibot_reconnect: Vec<u64>,
    pub aibot_auth_backoff_secs: u64,
    pub aibot_kicked_wait_secs: u64,
    pub aibot_max_kicks: u32,
}

fn parse_keys(multi: Option<String>, single: Option<String>) -> anyhow::Result<BTreeMap<i64, [u8; 32]>> {
    let mut m = BTreeMap::new();
    let mut add = |ver: i64, h: &str| -> anyhow::Result<()> {
        let raw = hex::decode(h.trim())?;
        let k: [u8; 32] = raw.try_into().map_err(|_| anyhow::anyhow!("master key v{ver} must be 32 bytes (64 hex chars)"))?;
        m.insert(ver, k);
        Ok(())
    };
    if let Some(multi) = multi.filter(|s| !s.trim().is_empty()) {
        for part in multi.split(',') {
            let (v, h) = part.trim().split_once(':').ok_or_else(|| anyhow::anyhow!("GATEWAY_MASTER_KEYS format is 2:<hex>,1:<hex>"))?;
            add(v.parse()?, h)?;
        }
    } else if let Some(s) = single {
        add(1, &s)?;
    }
    Ok(m)
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let e = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let master_keys = parse_keys(e("GATEWAY_MASTER_KEYS"), e("GATEWAY_MASTER_KEY"))?;
        if master_keys.is_empty() {
            anyhow::bail!("GATEWAY_MASTER_KEY is required (64 hex chars). Generate: openssl rand -hex 32");
        }
        let admin_token = e("GATEWAY_ADMIN_TOKEN").unwrap_or_default();
        if admin_token.len() < 16 {
            anyhow::bail!("GATEWAY_ADMIN_TOKEN is required (at least 16 chars)");
        }
        let n = |k: &str, d: i64| e(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let flag = |k: &str, d: bool| e(k).map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(d);
        let list = |k: &str| e(k).map(|v| v.split(',').map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect::<Vec<_>>()).unwrap_or_default();
        let public_base = e("PUBLIC_BASE_URL").unwrap_or_else(|| "http://127.0.0.1:8080".into());
        let oidc = match (e("OIDC_ISSUER"), e("OIDC_CLIENT_ID"), e("OIDC_CLIENT_SECRET")) {
            (Some(issuer), Some(client_id), Some(client_secret)) => Some(OidcCfg {
                issuer,
                client_id,
                client_secret,
                redirect_url: e("OIDC_REDIRECT_URL").unwrap_or_else(|| format!("{}/auth/oidc/callback", public_base.trim_end_matches('/'))),
                scopes: e("OIDC_SCOPES").unwrap_or_else(|| "openid email profile".into()).split_whitespace().map(String::from).collect(),
                provider_name: e("OIDC_PROVIDER_NAME").unwrap_or_else(|| "SSO".into()),
                allowed_domains: list("OIDC_ALLOWED_EMAIL_DOMAINS"),
                admin_emails: list("OIDC_ADMIN_EMAILS"),
                auto_create: flag("OIDC_AUTO_CREATE", true),
                link_by_email: flag("OIDC_LINK_BY_EMAIL", false),
            }),
            _ => None,
        };
        let mut local_login_enabled = flag("LOCAL_LOGIN_ENABLED", true);
        if !local_login_enabled && oidc.is_none() {
            eprintln!("warning: LOCAL_LOGIN_ENABLED=0 ignored because OIDC is not configured");
            local_login_enabled = true;
        }
        Ok(Self {
            oidc,
            local_login_enabled,
            allow_registration: flag("ALLOW_REGISTRATION", false),
            listen: e("LISTEN").unwrap_or_else(|| "0.0.0.0:8080".into()),
            database_url: e("DATABASE_URL").unwrap_or_else(|| "sqlite://data/gateway.db?mode=rwc".into()),
            admin_token,
            master_keys,
            media_dir: e("MEDIA_DIR").unwrap_or_else(|| "data/media".into()).into(),
            media_retention_secs: n("MEDIA_RETENTION_DAYS", 7) * 86400,
            retention_secs: n("RETENTION_DAYS", 30) * 86400,
            wecom_base: e("WECOM_BASE_URL"),
            wecom_timeout_secs: n("WECOM_TIMEOUT_SECS", 15) as u64,
            workers: n("WORKERS", 4) as usize,
            lease_secs: n("LEASE_SECS", 60),
            max_attempts: n("MAX_ATTEMPTS", 5),
            backoff: vec![2, 5, 15, 60, 300],
            recipient_limit_per_min: n("RECIPIENT_LIMIT_PER_MIN", 20) as usize,
            duplicate_check_interval: n("DUPLICATE_CHECK_INTERVAL", 900),
            sync_wait_max_secs: 30,
            hook_max_attempts: n("HOOK_MAX_ATTEMPTS", 8),
            hook_backoff: vec![5, 15, 60, 300, 900, 3600, 3600],
            poll_ms: n("POLL_MS", 500) as u64,
            public_base,
            aibot_ws_url: e("AIBOT_WS_URL").unwrap_or_else(|| "wss://openws.work.weixin.qq.com".into()),
            aibot_ping_secs: 30,
            aibot_resp_timeout_secs: 10,
            aibot_reconnect: vec![1, 2, 5, 10, 30, 60],
            aibot_auth_backoff_secs: 300,
            aibot_kicked_wait_secs: 60,
            aibot_max_kicks: 3,
        })
    }

    /// Defaults suitable for tests: fast polling and small backoffs.
    pub fn for_test(db_url: String, media_dir: PathBuf, wecom_base: String) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(1, [7u8; 32]);
        Self {
            oidc: None,
            local_login_enabled: true,
            allow_registration: true,
            listen: "127.0.0.1:0".into(),
            database_url: db_url,
            admin_token: "test-admin-token-123456".into(),
            master_keys: keys,
            media_dir,
            media_retention_secs: 3600,
            retention_secs: 3600,
            wecom_base: Some(wecom_base),
            wecom_timeout_secs: 5,
            workers: 2,
            lease_secs: 60,
            max_attempts: 5,
            backoff: vec![0, 0, 0, 0, 0],
            recipient_limit_per_min: 20,
            duplicate_check_interval: 900,
            sync_wait_max_secs: 30,
            hook_max_attempts: 4,
            hook_backoff: vec![0, 0, 0, 0],
            poll_ms: 30,
            public_base: "http://gw.test".into(),
            aibot_ws_url: "ws://127.0.0.1:1".into(),
            aibot_ping_secs: 1,
            aibot_resp_timeout_secs: 2,
            aibot_reconnect: vec![0, 1],
            aibot_auth_backoff_secs: 1,
            aibot_kicked_wait_secs: 1,
            aibot_max_kicks: 3,
        }
    }
}
