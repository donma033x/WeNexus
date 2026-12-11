pub mod api;
pub mod aibot;
pub mod appcfg;
pub mod apps;
pub mod auth;
pub mod console;
pub mod config;
pub mod db;
pub mod errors;
pub mod hooks;
pub mod inbox;
pub mod kf;
pub mod media;
pub mod openapi;
pub mod outbox;
pub mod safenet;
pub mod retention;
pub mod rotate;
pub mod secure;
pub mod settings;
pub mod setup_guide;
pub mod tokens;
pub mod watchdog;
pub mod wecom_login;

use std::{
    collections::{HashMap, VecDeque},
    sync::{atomic::AtomicU64, Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Metrics {
    pub enqueued: AtomicU64,
    pub sent: AtomicU64,
    pub failed: AtomicU64,
    pub retried: AtomicU64,
    pub inbound: AtomicU64,
    pub hook_delivered: AtomicU64,
    pub hook_dead: AtomicU64,
}

pub struct AppState {
    pub db: db::Db,
    pub keys: secure::Keys,
    pub cfg: config::Config,
    rt: std::sync::RwLock<settings::Runtime>,
    oidc: std::sync::RwLock<Option<config::OidcCfg>>,
    pub client: wecom_client::Client,
    pub tokens: tokens::TokenCache,
    pub http: reqwest::Client,
    pub metrics: Metrics,
    pub aibot: aibot::Hub,
    limiter: Mutex<HashMap<String, VecDeque<Instant>>>,
    login_fails: Mutex<HashMap<String, VecDeque<Instant>>>,
    pub egress: Mutex<Option<(String, Instant)>>,
    /// Per-app cache of WeCom's published callback egress IPs (advisory source check on /cb/*).
    pub cb_ips: Mutex<HashMap<String, (Vec<String>, Instant)>>,
}

pub type St = Arc<AppState>;

impl AppState {
    pub async fn new(cfg: config::Config) -> anyhow::Result<St> {
        let db = db::Db::connect(&cfg.database_url).await?;
        tokio::fs::create_dir_all(&cfg.media_dir).await?;
        let keys = secure::Keys(cfg.master_keys.clone());
        let oidc = settings::load_oidc(&db, &keys, &cfg).await;
        let rt = settings::Runtime::load(&db, oidc.is_some(), &cfg).await;
        Ok(Arc::new(AppState {
            rt: std::sync::RwLock::new(rt),
            oidc: std::sync::RwLock::new(oidc),
            db,
            keys,
            client: wecom_client::Client::new(cfg.wecom_base.as_deref(), Duration::from_secs(cfg.wecom_timeout_secs)),
            tokens: Default::default(),
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).redirect(reqwest::redirect::Policy::none()).build()?,
            metrics: Default::default(),
            aibot: Default::default(),
            limiter: Default::default(),
            login_fails: Default::default(),
            egress: Default::default(),
            cb_ips: Default::default(),
            cfg,
        }))
    }

    pub fn rt(&self) -> settings::Runtime {
        self.rt.read().unwrap().clone()
    }

    pub fn oidc(&self) -> Option<config::OidcCfg> {
        self.oidc.read().unwrap().clone()
    }

    pub fn set_oidc(&self, o: Option<config::OidcCfg>) {
        *self.oidc.write().unwrap() = o;
    }

    pub fn set_rt(&self, r: settings::Runtime) {
        *self.rt.write().unwrap() = r;
    }

    pub fn login_throttled(&self, email: &str) -> bool {
        let mut g = self.login_fails.lock().unwrap();
        let q = g.entry(email.to_string()).or_default();
        while q.front().map(|t| t.elapsed() > Duration::from_secs(300)).unwrap_or(false) {
            q.pop_front();
        }
        q.len() >= self.rt().login_max_fails
    }

    pub fn login_failed(&self, email: &str) {
        self.login_fails.lock().unwrap().entry(email.to_string()).or_default().push_back(Instant::now());
    }

    /// Generic sliding window: records the hit and returns true if under `limit` within `secs`.
    pub fn check_window(&self, key: &str, limit: usize, secs: u64) -> bool {
        let now = Instant::now();
        let mut g = self.limiter.lock().unwrap();
        let q = g.entry(key.to_string()).or_default();
        while q.front().map(|t| now.duration_since(*t) > Duration::from_secs(secs)).unwrap_or(false) {
            q.pop_front();
        }
        if q.len() >= limit {
            return false;
        }
        q.push_back(now);
        true
    }

    /// Sliding 60s window per (app, recipient). Returns the recipients that are over the limit, and records
    /// the send only when none are.
    pub fn check_recipients(&self, app_id: &str, to: &[String]) -> Option<Vec<String>> {
        let now = Instant::now();
        let mut g = self.limiter.lock().unwrap();
        let mut hot = vec![];
        for r in to.iter().filter(|r| *r != "@all") {
            let q = g.entry(format!("{app_id}|{r}")).or_default();
            while q.front().map(|t| now.duration_since(*t) > Duration::from_secs(60)).unwrap_or(false) {
                q.pop_front();
            }
            if q.len() >= self.rt().recipient_limit_per_min {
                hot.push(r.clone());
            }
        }
        if !hot.is_empty() {
            return Some(hot);
        }
        for r in to.iter().filter(|r| *r != "@all") {
            g.entry(format!("{app_id}|{r}")).or_default().push_back(now);
        }
        None
    }
}

/// Start queue workers, the lease reaper, the inbox deliverer and the media cleaner.
pub fn spawn_workers(st: &St) {
    for _ in 0..st.cfg.workers.max(1) {
        tokio::spawn(outbox::worker_loop(st.clone()));
    }
    tokio::spawn(outbox::reaper_loop(st.clone()));
    tokio::spawn(inbox::worker_loop(st.clone()));
    tokio::spawn(media::cleanup_loop(st.clone()));
    tokio::spawn(retention::retention_loop(st.clone()));
    tokio::spawn(aibot::start_all(st.clone()));
    tokio::spawn(kf::poll_loop(st.clone()));
    tokio::spawn(watchdog::run(st.clone()));
}
