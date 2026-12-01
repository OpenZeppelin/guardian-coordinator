use std::net::SocketAddr;
use std::time::Duration;

use coordinator_server::{AppConfig, build_app};

const DEFAULT_HTTP_ADDR: &str = "127.0.0.1:3100";
const DEFAULT_SHUTDOWN_READY_DELAY: Duration = Duration::from_secs(5);
const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(20);

async fn signal() {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

fn seconds(
    name: &str,
    range: std::ops::RangeInclusive<u64>,
    default: Duration,
) -> Result<Duration, String> {
    match std::env::var(name) {
        Ok(raw) => raw
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|secs| range.contains(secs))
            .map(Duration::from_secs)
            .ok_or_else(|| {
                format!(
                    "{name} must be between {} and {}",
                    range.start(),
                    range.end()
                )
            }),
        Err(_) => Ok(default),
    }
}

fn shutdown_grace() -> Result<Duration, String> {
    seconds(
        "GUARDIAN_SHUTDOWN_GRACE_SECS",
        1..=300,
        DEFAULT_SHUTDOWN_GRACE,
    )
}

fn shutdown_ready_delay() -> Result<Duration, String> {
    seconds(
        "GUARDIAN_SHUTDOWN_READY_DELAY_SECS",
        0..=60,
        DEFAULT_SHUTDOWN_READY_DELAY,
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    coordinator_server::init_logging()?;
    coordinator_server::install_panic_hook();

    let addr: SocketAddr = std::env::var("GUARDIAN_HTTP_ADDR")
        .unwrap_or_else(|_| DEFAULT_HTTP_ADDR.to_string())
        .trim()
        .parse()
        .map_err(|_| "GUARDIAN_HTTP_ADDR must be host:port")?;
    let grace = shutdown_grace()?;
    let ready_delay = shutdown_ready_delay()?;
    let mut stop = Box::pin(signal());
    let app = tokio::select! {
        app = async { build_app(AppConfig::from_env().await?).await } => app?,
        () = &mut stop => {
            tracing::info!("shutdown requested during startup; exiting");
            std::process::exit(0);
        }
    };

    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "guardian coordinator listening");
    let (stopping_tx, stopping_rx) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        stop.await;
        coordinator_core::health::begin_shutdown();
        tracing::info!(
            ready_delay_secs = ready_delay.as_secs(),
            "shutdown requested; reporting not ready before closing the listener"
        );
        tokio::time::sleep(ready_delay).await;
        tracing::info!("draining in-flight requests");
        let _ = stopping_tx.send(());
    });
    let drain = async move {
        if stopping_rx.await.is_ok() {
            tokio::time::sleep(grace).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let mut drain = std::pin::pin!(drain);
    tokio::select! {
        result = server => result?,
        () = &mut drain => {
            tracing::error!(grace_secs = grace.as_secs(), "drain did not finish in time; exiting");
            std::process::exit(1);
        }
    }
    // Connections are closed; handlers whose requests timed out may still be
    // writing. They get the rest of the same grace period.
    tokio::select! {
        () = coordinator_core::http::handlers_finished() => {
            tracing::info!("drained; exiting");
            Ok(())
        }
        () = &mut drain => {
            tracing::error!(grace_secs = grace.as_secs(), "handlers did not finish in time; exiting");
            std::process::exit(1);
        }
    }
}
