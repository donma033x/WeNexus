use gateway::{api, config::Config, spawn_workers, AppState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let cfg = Config::from_env()?;
    if std::env::args().nth(1).as_deref() == Some("rotate-keys") {
        // Offline master key rotation: dry run unless --apply. See gateway::rotate.
        let apply = std::env::args().any(|a| a == "--apply");
        let db = gateway::db::Db::connect(&cfg.database_url).await?;
        let keys = gateway::secure::Keys(cfg.master_keys.clone());
        let r = gateway::rotate::reencrypt_all(&db, &keys, apply).await?;
        println!("current key version {}: {} apps and {} settings need re-encryption ({} values checked, {} already current){}", keys.current(), r.apps, r.settings, r.values, r.already_current, if apply { " - APPLIED" } else { " - dry run, nothing written (add --apply)" });
        return Ok(());
    }
    let listen = cfg.listen.clone();
    let st = AppState::new(cfg).await?;
    spawn_workers(&st);
    let app = api::router(st.clone());
    let l = tokio::net::TcpListener::bind(&listen).await?;
    tracing::info!("wenexus listening on {listen}");
    axum::serve(l, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
