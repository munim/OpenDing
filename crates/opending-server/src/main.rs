//! OpenDing self-hosted sync and collaboration server binary entrypoint.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use opending_server::admin_cli::{ServerCli, TopLevelCommand, run_admin_command};
use opending_server::app::{AppState, STATIC_DIR_ENV, build_app};
use opending_server::auth::AuthConfig;
use opending_server::backup::cli::{resolve_sqlite_source_path, run_from_args as run_backup_cli};
use opending_server::backup::{BackupConfig, BackupMetrics, BackupService};
use opending_server::config::ServerConfig;
use opending_server::db::connect_repository;
use opending_server::observability::{
    MetricsConfig, build_dedicated_metrics_router, init_tracing_from_env,
};
use opending_server::realtime::RealtimeHub;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(String::as_str) == Some("backup") {
        if let Err(err) = run_backup_cli(&raw_args[1..]).await {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let cli = ServerCli::parse();

    if let Some(TopLevelCommand::Admin(admin_args)) = cli.command {
        let server_config = match ServerConfig::from_env() {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("error: failed to load configuration: {err}");
                std::process::exit(1);
            }
        };
        let mut stdin = std::io::stdin().lock();
        let mut stdout = std::io::stdout().lock();
        if let Err(err) =
            run_admin_command(admin_args, &server_config, &mut stdin, &mut stdout).await
        {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
        return;
    }

    init_tracing_from_env();

    if let Err(err) = run().await {
        tracing::error!(error = %err, "opending-server exited with error");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let server_config = ServerConfig::from_env()?;
    let auth_config = AuthConfig::from_env(&server_config)?;
    let backup_config = BackupConfig::from_env()?;
    let metrics_config = MetricsConfig::from_env()?;
    let static_dir = std::env::var(STATIC_DIR_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    tracing::info!(
        version = opending_core::version(),
        backend = ?server_config.database_backend,
        bind_addr = %server_config.bind_addr,
        public_url = %server_config.public_url,
        static_dir = ?static_dir,
        metrics_public_enabled = metrics_config.is_public_metrics_enabled(),
        metrics_bind_addr = ?metrics_config.bind_addr,
        "starting opending-server"
    );

    let repo = connect_repository(&server_config).await?;
    let state = AppState::new(
        server_config.clone(),
        repo,
        auth_config,
        RealtimeHub::default(),
    )?
    .with_metrics_config(metrics_config.clone())
    .with_static_dir(static_dir);

    let (scheduler_shutdown_tx, scheduler_shutdown_rx) = tokio::sync::watch::channel(false);
    let scheduler_handle = state
        .reminders
        .spawn_scheduler(scheduler_shutdown_rx.clone());
    let webhook_worker_handle = state.webhooks.spawn_worker(scheduler_shutdown_rx.clone());
    let imap_supervisor_handle = state.email_ingest.spawn_imap_supervisor(
        Arc::clone(&state.repo),
        Arc::clone(&state.sync),
        scheduler_shutdown_rx.clone(),
    );
    let calendar_poller_handle = state
        .calendar_sync
        .spawn_poller(scheduler_shutdown_rx.clone());
    let backup_scheduler_handle = if backup_config.is_enabled() {
        match resolve_sqlite_source_path(&server_config) {
            Ok(sqlite_path) => {
                let backup_service = Arc::new(BackupService::from_config(
                    sqlite_path,
                    backup_config,
                    Arc::new(BackupMetrics::new()),
                )?);
                Some(backup_service.spawn_scheduler(scheduler_shutdown_rx.clone()))
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "backup destination configured but SQLite hot backup scheduler cannot run on this database"
                );
                None
            }
        }
    } else {
        if backup_config.cron_configured {
            tracing::warn!(
                "OPENDING_BACKUP_CRON is set without OPENDING_BACKUP_LOCAL_DIR or OPENDING_BACKUP_S3_BUCKET; skipping backup scheduler"
            );
        }
        None
    };

    let metrics_server_handle = if let Some(metrics_bind) = metrics_config.bind_addr {
        let metrics_listener = TcpListener::bind(metrics_bind).await?;
        let metrics_local_addr = metrics_listener.local_addr()?;
        tracing::info!(
            addr = %metrics_local_addr,
            "opending-server dedicated metrics listener started"
        );
        let metrics_router = build_dedicated_metrics_router(state.observability.clone());
        let mut metrics_shutdown_rx = scheduler_shutdown_rx;
        Some(tokio::spawn(async move {
            let shutdown = async move {
                while !*metrics_shutdown_rx.borrow() {
                    if metrics_shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            };
            if let Err(err) = axum::serve(metrics_listener, metrics_router)
                .with_graceful_shutdown(shutdown)
                .await
            {
                tracing::error!(error = %err, "dedicated metrics listener exited with error");
            }
        }))
    } else {
        None
    };

    let app = build_app(state);
    let listener = TcpListener::bind(server_config.bind_addr).await?;
    let local_addr = listener.local_addr()?;
    tracing::info!(addr = %local_addr, "opending-server listening");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    let _ = scheduler_shutdown_tx.send(true);
    if let Some(handle) = metrics_server_handle
        && let Err(err) = handle.await
    {
        tracing::warn!(error = %err, "dedicated metrics listener task join error during shutdown");
    }
    if let Err(err) = scheduler_handle.await {
        tracing::warn!(error = %err, "reminder scheduler task join error during shutdown");
    }
    if let Err(err) = webhook_worker_handle.await {
        tracing::warn!(error = %err, "webhook worker task join error during shutdown");
    }
    if let Err(err) = imap_supervisor_handle.await {
        tracing::warn!(error = %err, "IMAP supervisor task join error during shutdown");
    }
    if let Err(err) = calendar_poller_handle.await {
        tracing::warn!(error = %err, "calendar sync poller task join error during shutdown");
    }
    if let Some(handle) = backup_scheduler_handle
        && let Err(err) = handle.await
    {
        tracing::warn!(error = %err, "backup scheduler task join error during shutdown");
    }

    tracing::info!("opending-server shut down cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "failed to install Ctrl+C signal handler");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to install SIGTERM signal handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {
            tracing::info!("received SIGINT, initiating graceful shutdown");
        }
        () = terminate => {
            tracing::info!("received SIGTERM, initiating graceful shutdown");
        }
    }
}
