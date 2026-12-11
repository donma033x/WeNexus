//! Periodic deletion of terminal inbox/outbox rows: history exists for debugging
//! and replay, not for unbounded storage. RETENTION_DAYS (default 30) bounds how
//! long delivered/dead rows are kept, so the sqlite file stops growing without
//! limit. Media files have their own shorter TTL in media.rs.

use std::time::Duration;

use tracing::info;

use crate::db::now_ms;
use crate::{p, St};

/// Delete terminal rows older than the retention window. Returns (inbox, outbox)
/// deleted counts. Active rows (pending/fetching/delivering/queued/sending) are
/// never touched.
pub async fn sweep_once(st: &St) -> anyhow::Result<(u64, u64)> {
    let cutoff = now_ms() - st.cfg.retention_secs * 1000;
    let i = st
        .db
        .exec(
            "DELETE FROM inbox WHERE created_at < ? AND state IN ('delivered','dead')",
            p![cutoff],
        )
        .await?;
    let o = st
        .db
        .exec(
            "DELETE FROM outbox WHERE created_at < ? AND state IN ('sent','partial','dead')",
            p![cutoff],
        )
        .await?;
    Ok((i, o))
}

pub async fn retention_loop(st: St) {
    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        match sweep_once(&st).await {
            Ok((0, 0)) => {}
            Ok((i, o)) => info!(inbox = i, outbox = o, "retention sweep removed terminal rows"),
            Err(e) => tracing::warn!("retention sweep failed: {e:#}"),
        }
    }
}
