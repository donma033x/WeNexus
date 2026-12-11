//! access_token cache. A token lives 7200s; WeCom may expire it early. Refresh 5 minutes ahead, serialize
//! refreshes per (app, secret fingerprint) so a wrong secret never rides on a cached token and concurrent
//! workers do not hammer the gettoken frequency limit; on 40014/42001 drop only the token that failed.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use wecom_client::{Client, ClientError};

type Slot = Arc<Mutex<Option<(String, Instant)>>>;

#[derive(Default)]
pub struct TokenCache {
    slots: std::sync::Mutex<HashMap<String, Slot>>,
}

impl TokenCache {
    fn slot(&self, key: &str) -> Slot {
        self.slots.lock().unwrap().entry(key.to_string()).or_default().clone()
    }

    pub async fn get(&self, client: &Client, key: &str, corpid: &str, secret: &str) -> Result<String, ClientError> {
        let slot = self.slot(key);
        let mut g = slot.lock().await;
        if let Some((t, exp)) = g.as_ref() {
            if *exp > Instant::now() + Duration::from_secs(300) {
                return Ok(t.clone());
            }
        }
        let (tok, ttl) = client.gettoken(corpid, secret).await?;
        *g = Some((tok.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(tok)
    }

    pub async fn invalidate(&self, key: &str, bad: &str) {
        let slot = self.slot(key);
        let mut g = slot.lock().await;
        if g.as_ref().map(|(t, _)| t == bad).unwrap_or(false) {
            *g = None;
        }
    }
}
