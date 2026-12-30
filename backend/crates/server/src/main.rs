//! Server — HTTP composition root
//!
//! # Purpose
//! Thin binary that loads config, initialises observability, builds shared
//! state (database pool, Redis cache), assembles the Axum router, and binds
//! the HTTP listener with graceful shutdown.
//!
//! # Public Interfaces
//! (Binary crate — no public API. See `server::router` and `server::state`
//! for crate-internal re-exports used by integration tests.)
//!
//! # Dependencies
//! - `config`, `db`, `cache`, `observability`, `kernel`
//! - `axum`, `tokio`, `tower-http`
//!
//! # Extension Points
//! - Add `AppState` fields and seed them in `main`.
//! - Register additional health checks in `health_checks` vec.

use config::AppConfig;
use knowledge::indexer;
use server::router;
use server::run_mode::RunMode;
use server::state::AppState;
use std::sync::Arc;
use std::time::Duration;
use storage::StorageKind;
use tokio::net::TcpListener;
use tokio::task::JoinSet;

fn validate_worker_storage(mode: RunMode, kind: StorageKind) -> Result<(), &'static str> {
    if mode == RunMode::Worker && kind == StorageKind::InMemory {
        return Err("APP_RUN_MODE=worker requires shared S3-compatible object storage");
    }
    Ok(())
}

// A process that cannot load its configuration, bind its port or install its signal handlers
// reports the error and stops: this is startup, not a request path (MOH-83).
#[allow(clippy::expect_used, clippy::unwrap_used)]
#[tokio::main]
async fn main() {
    // No-op if `.env` is absent; never overrides vars already set in the environment.
    dotenvy::dotenv().ok();

    // Migrations are a separate step, never part of serving: they run as the schema owner
    // (`app_owner`) over their own connection string, while the server connects as
    // `app_runtime`, which cannot change the schema (ADR-004 section 3).
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        std::process::exit(migrate().await);
    }
    if std::env::args().nth(1).as_deref() == Some("audit") {
        if std::env::args().nth(2).as_deref() == Some("verify") {
            let args: Vec<String> = std::env::args().skip(3).collect();
            std::process::exit(verify_audit(&args).await);
        }
        eprintln!("usage: server audit verify [--checkpoints -] [--incomplete]");
        std::process::exit(2);
    }
    // The container health check: asks this server's own `/ready`, reads no secrets (MOH-81).
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        std::process::exit(server::healthcheck::run());
    }
    // Prints a new signing key in the format `AUTH_SIGNING_KEYS` takes (ADR-005 §2). The private key
    // goes to the secret store, never into the repository.
    if std::env::args().nth(1).as_deref() == Some("keygen") {
        let kid = std::env::args()
            .nth(2)
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%d").to_string());
        match identity::keys::generated_key_json(&kid) {
            Ok(json) => {
                println!("{json}");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("Could not generate a key: {e}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args().nth(1).as_deref() == Some("secrets") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(secrets_command(&args).await);
    }

    let mode = match RunMode::from_env() {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("Config error: {e}");
            std::process::exit(1);
        }
    };

    // The public gateway serves no cookie sessions and decrypts no AI provider keys, so it doesn't
    // load the secrets for them at all (ADR-010 section 3). It still needs the integration secrets
    // key to verify channel-webhook signatures until envelope encryption (ADR-014) replaces it.
    let loaded = AppConfig::from_env_for_mode(mode.paddle_config_mode());
    let config = match loaded {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Config error: {e}");
            std::process::exit(1);
        }
    };

    let sse_revalidation = config::SseRevalidation::from_env().unwrap_or_else(|error| {
        eprintln!("Config error: {error}");
        std::process::exit(1);
    });

    // A process that signs in users needs a signing key; production and staging don't invent one.
    if matches!(mode, RunMode::Api | RunMode::All) {
        if let Err(e) = identity::keys::validate_startup(&config.environment, true) {
            eprintln!("Config error: {e}");
            std::process::exit(1);
        }
    }

    observability::init_observability(
        config.log_format.clone(),
        config.otlp_endpoint.clone(),
        config.trace_sample_ratio,
        config.sentry_dsn.clone(),
        config.release_sha.clone(),
    );

    tracing::info!(run_mode = %mode, "starting");
    if mode != RunMode::All {
        tracing::warn!(
            run_mode = %mode,
            "split run mode: realtime events and agent presence are in-process (ADR-009 RT1), so \
             events produced in another process are not delivered to clients connected here"
        );
    }

    let db = db::lazy_pool(
        &config.database_url,
        config.db_max_connections,
        Duration::from_millis(config.db_acquire_timeout_ms),
    );

    let cache = Arc::new(match cache::Cache::new(&config.redis_url) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("Failed to create Redis client (will retry on first use): {e}");
            cache::Cache::new("redis://127.0.0.1:6379").unwrap()
        }
    });

    use cache::RedisHealthCheck;
    use db::PgHealthCheck;

    // Object storage is chosen here, before the state, so that readiness can ask it too.
    let (storage, storage_backend) =
        storage::select_storage(config.s3.as_ref(), config.outbound_http.storage).await;
    if let Err(error) = validate_worker_storage(mode, storage_backend.kind) {
        eprintln!("Config error: {error}");
        std::process::exit(1);
    }

    // What `/ready` checks: the three dependencies a request needs (PostgreSQL, Redis, object
    // storage), each inside `READY_PROBE_TIMEOUT_MS` (MOH-81).
    let mut health_checks: Vec<Arc<dyn observability::health::HealthCheck>> = vec![
        Arc::new(PgHealthCheck::new(db.clone())),
        Arc::new(RedisHealthCheck::new((*cache).clone())),
        Arc::new(storage::StorageHealthCheck::new(
            storage.clone(),
            storage_backend,
        )),
    ];

    observability::metrics::spawn_dependency_updater(health_checks.clone());

    // Set when the process is told to stop; fails readiness first, before the server drains. Not
    // part of the `dependency_up` metric above: it is not a dependency.
    let draining = Arc::new(std::sync::atomic::AtomicBool::new(false));
    health_checks.push(Arc::new(observability::health::DrainingCheck::new(
        draining.clone(),
    )));

    if mode != RunMode::Gateway {
        let pool = db.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
            observability::metrics::mark_db_table_size_collected();
            loop {
                interval.tick().await;
                if let Ok((pending, _, _)) = platform::queries::queue_health(&pool).await {
                    observability::metrics::set_outbox_backlog(pending);
                }
                if let Ok((pending, age)) = identity::password_reset::queue_health(&pool).await {
                    observability::metrics::set_password_reset_queue_health(pending, age);
                }
                if let Ok((pending, age)) = identity::login_lockout::queue_health(&pool).await {
                    observability::metrics::set_login_lockout_queue_health(pending, age);
                }
                match db::table_size::monitored_table_sizes(&pool).await {
                    Ok(tables) => {
                        observability::metrics::mark_db_table_size_collected();
                        for table in tables {
                            observability::metrics::set_db_table_size(
                                &table.name,
                                table.total_bytes,
                                table.estimated_rows,
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "failed to collect database table size metrics")
                    }
                }
            }
        });
    }

    let escalations_runtime =
        escalations::presence::Runtime::new(db.clone(), Duration::from_secs(45));
    if mode.runs_workers() {
        if let Err(e) = escalations_runtime.startup_sweep().await {
            tracing::warn!(error = %e, "escalations startup sweep encountered errors (continuing)");
        }
    }

    let ai_service = ai::AiService::from_config(db.clone(), &config).expect("AI service init");

    let budget_resolver = Arc::new(cache::limiter::BudgetResolver::new(
        config.rate_limit_max_override,
    ));

    let state = AppState {
        config: Arc::new(config),
        db,
        cache,
        health_checks,
        escalations: escalations_runtime,
        ai: ai_service,
        budget_resolver,
    };

    let email_sender = router::configured_email_sender(&state.config);

    let mut workers = if mode.runs_workers() {
        spawn_workers(&state, storage.clone(), email_sender.clone())
    } else {
        JoinSet::new()
    };

    let bus = if mode.serves_api() {
        state.cache.stream_revocation_bus(&mut workers)
    } else {
        kernel::stream_revocation::Bus::default()
    };
    let app = router::app_for_mode(state.clone(), mode, email_sender.clone(), storage.clone())
        .layer(axum::Extension(bus))
        .layer(axum::Extension(sse_revalidation));

    let drain_delay = server::shutdown::readiness_drain_delay(state.config.shutdown_grace_seconds);
    let address = format!("{}:{}", state.config.bind_address, state.config.port);
    let listener = TcpListener::bind(&address)
        .await
        .expect("failed to bind HTTP listener");
    tracing::info!(%address, "server listening");

    tokio::select! {
        result = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).with_graceful_shutdown(shutdown_signal(draining, drain_delay)) => {
            result.expect("server failed");
        }
        // Pending forever when this mode runs no workers (the set is empty).
        Some(finished) = workers.join_next() => {
            // A worker that stops leaves a process that looks ready but does no work, so the
            // process must not keep running. Report it, flush telemetry, and exit non-zero so the
            // orchestrator restarts it.
            tracing::error!(worker = ?finished, "background worker stopped unexpectedly; exiting");
            observability::errors::flush(Duration::from_secs(2));
            std::process::exit(1);
        }
    }

    tracing::info!("observability: flushing remaining events");
    observability::errors::flush(Duration::from_secs(2));
    tracing::info!("graceful shutdown complete");
}

/// Starts every background worker and sweeper and returns the set, so `main` can stop the process
/// when one of them ends. Only the `worker` and `all` modes call this.
// Builds the WhatsApp HTTP client while the workers start: invalid timeout settings were already
// refused by the configuration, so a failure here stops the process at startup (MOH-83).
#[allow(clippy::expect_used)]
fn spawn_workers(
    state: &AppState,
    storage: Arc<dyn storage::ObjectStorage>,
    email_sender: Arc<dyn email::EmailSender>,
) -> JoinSet<&'static str> {
    let delivery_worker = tokio::spawn(tenancy::invitations::run_invitation_delivery_worker(
        state.db.clone(),
        email_sender.clone(),
    ));
    let billing_reminder_worker =
        tokio::spawn(billing::infrastructure::events::run_reminder_worker(
            state.db.clone(),
            email_sender.clone(),
            state.config.public_dashboard_url.clone(),
        ));
    let password_reset_delivery_worker =
        tokio::spawn(identity::password_reset::run_delivery_worker(
            state.db.clone(),
            email_sender.clone(),
            state.config.public_dashboard_url.clone(),
        ));
    let login_lockout_notification_worker =
        tokio::spawn(identity::login_lockout::run_notification_worker(
            state.db.clone(),
            email_sender.clone(),
            state.config.public_dashboard_url.clone(),
        ));
    let (unsubscribe_keys, ephemeral_keys) =
        notifications::email_channel::infrastructure::unsubscribe_token::configured_or_ephemeral(
            &state.config.email.unsubscribe_keys,
        )
        .expect("email unsubscribe keys must be valid");
    if ephemeral_keys {
        tracing::warn!(
            "email unsubscribe links use a process-local key and will stop working after a restart"
        );
    }
    let email_delivery_config = Arc::new(
        notifications::email_channel::infrastructure::worker::DeliveryConfig {
            hourly_cap: state.config.email.hourly_cap,
            dashboard_base: state.config.public_dashboard_url.clone(),
            unsubscribe_keys,
            unsubscribe_ttl_days: state.config.email.unsubscribe_ttl_days,
        },
    );
    let notification_email_sender: Arc<dyn email::EmailSender> = if email_sender.is_configured() {
        email_sender
    } else {
        Arc::new(email::noop::NotificationEmailFallback)
    };
    let notification_email_worker = tokio::spawn(
        notifications::email_channel::infrastructure::runner::run_email_worker(
            state.db.clone(),
            notification_email_sender,
            email_delivery_config,
            state.config.email.digest_hour_utc,
            state.config.email.delivery_retention_days,
        ),
    );
    let escalation_worker = tokio::spawn(escalations::events::run_escalation_outbox_worker(
        state.db.clone(),
        state.escalations.clone(),
    ));
    let sla_sweeper = {
        let pool = state.db.clone();
        let seconds = std::env::var("SLA_SWEEP_INTERVAL_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| (1..=86_400).contains(value))
            .unwrap_or(15);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(seconds));
            loop {
                interval.tick().await;
                if let Err(error) = escalations::sla_sweeper::sweep(&pool).await {
                    tracing::warn!(%error, "SLA sweep failed");
                }
            }
        })
    };
    let agent_responder_worker = tokio::spawn(ai::agent_responder::run_agent_responder_worker(
        state.db.clone(),
        state.ai.clone(),
        state.ai_ports(),
    ));
    let widget_session_sweeper = {
        let pool = state.db.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 3600));
            loop {
                interval.tick().await;
                match widgets::queries::delete_expired_sessions(&pool).await {
                    Ok(count) => {
                        if count > 0 {
                            tracing::info!(count, "widget session sweep: deleted expired sessions");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(%e, "widget session sweep failed");
                    }
                }
            }
        })
    };
    let session_retention_sweeper = {
        let pool = state.db.clone();
        tokio::spawn(async move {
            let mut retention = tokio::time::interval(Duration::from_secs(6 * 3600));
            let mut access_sessions = tokio::time::interval(Duration::from_secs(60));
            access_sessions.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = access_sessions.tick() => {
                        match tenancy::sweep_platform_access_sessions(&pool).await {
                            Ok(count) if count > 0 => tracing::info!(count, "platform access session sweep"),
                            Ok(_) => {}
                            Err(error) => tracing::warn!(%error, "platform access session sweep failed"),
                        }
                    }
                    _ = retention.tick() => {
                        match identity::sessions::sweep_ended(&pool).await {
                            Ok(count) if count > 0 => tracing::info!(count, "session retention sweep: deleted ended sessions"),
                            Ok(_) => {}
                            Err(error) => tracing::warn!(%error, "session retention sweep failed"),
                        }
                        match identity::password_reset::sweep_tokens(&pool).await {
                            Ok(count) if count > 0 => tracing::info!(count, "password reset token sweep"),
                            Ok(_) => {}
                            Err(error) => tracing::warn!(%error, "password reset token sweep failed"),
                        }
                    }
                }
            }
        })
    };
    let tool_expiry_sweeper = {
        let pool = state.db.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            loop {
                interval.tick().await;
                match tools::approval::sweep_expired(&pool).await {
                    Ok(count) => {
                        if count > 0 {
                            tracing::info!(count, "tool expiry sweep: expired tool requests");
                        }
                    }
                    Err(e) => {
                        tracing::warn!(%e, "tool expiry sweep failed");
                    }
                }
            }
        })
    };
    let notification_retention_sweeper = {
        let pool = state.db.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 3600));
            loop {
                interval.tick().await;
                // Spans every tenant, so it goes through the audited function
                // `xtenant.notification_retention_sweep`.
                match sqlx::query_scalar::<_, i64>("SELECT xtenant.notification_retention_sweep()")
                    .fetch_one(&pool)
                    .await
                {
                    Ok(count) => {
                        if count > 0 {
                            tracing::info!(
                                count,
                                "notification retention sweep: deleted expired notifications"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(%e, "notification retention sweep failed");
                    }
                }
            }
        })
    };
    let integration_retention_sweeper = {
        let pool = state.db.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 3600));
            loop {
                interval.tick().await;
                match integrations::retention::sweep_expired(&pool).await {
                    Ok(count) => {
                        if count > 0 {
                            tracing::info!(
                                count,
                                "integration retention sweep: deleted expired rows"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(%e, "integration retention sweep failed");
                    }
                }
            }
        })
    };
    let knowledge_indexer_worker = tokio::spawn(indexer::run_knowledge_indexer_worker(
        state.db.clone(),
        Arc::new(server::ai_ports::AiEmbedder(state.ai.clone()))
            as Arc<dyn knowledge::indexer::Embedder>,
        storage.clone(),
    ));
    let notifications_worker = tokio::spawn(notifications::worker::run_notification_outbox_worker(
        state.db.clone(),
        state.escalations.clone(),
    ));
    let paddle_provider = router::configured_paddle_provider(state);
    let billing_provider_events_worker = tokio::spawn(billing::infrastructure::events::run_worker(
        state.db.clone(),
        paddle_provider.clone(),
    ));
    let deleted_tenant_cancellation_worker = paddle_provider.map(|provider| {
        tokio::spawn(
            billing::infrastructure::events::run_deleted_tenant_cancellation_worker(
                state.db.clone(),
                provider,
            ),
        )
    });

    let t = state.config.outbound_http.whatsapp;
    let whatsapp_settings = outbound::HttpSettings::from_millis(t.connect_ms, t.request_ms);
    let whatsapp_media_http =
        outbound::build_guarded(&whatsapp_settings).expect("WhatsApp media HTTP client init");
    let whatsapp_http =
        outbound::build(&whatsapp_settings.with_redirects(outbound::Redirects::Limited(3)))
            .expect("WhatsApp Graph HTTP client init");
    // WhatsApp channel workers (spec 029)
    // Behind a circuit breaker and bulkhead (MOH-40); its state is shown with the AI providers'
    // in the platform health view.
    let whatsapp_api: Arc<dyn whatsapp::api::WhatsAppApi> =
        Arc::new(whatsapp::guarded::GuardedWhatsAppApi::new(
            Arc::new(whatsapp::api::GraphWhatsAppApi::new(
                whatsapp_http,
                whatsapp_media_http,
            )),
            &state.ai.resilience(),
            whatsapp::guarded::default_policy(),
        ));
    let whatsapp_vault = integrations::crypto::vault_from_config(&state.db, &state.config).ok();
    let mut whatsapp_workers = Vec::new();
    if let Some(mk) = whatsapp_vault {
        let mk = Arc::new(mk);
        let media_worker = tokio::spawn(whatsapp::media::run_media_fetch_worker(
            state.db.clone(),
            whatsapp_api.clone(),
            storage.clone(),
            mk.clone(),
        ));
        let sender_worker = tokio::spawn(whatsapp::sender::run_whatsapp_sender_worker(
            state.db.clone(),
            whatsapp_api.clone(),
            mk,
        ));
        whatsapp_workers.push(("whatsapp media worker", media_worker));
        whatsapp_workers.push(("whatsapp sender worker", sender_worker));
    } else {
        tracing::warn!("integration_secrets_key not configured — whatsapp workers disabled");
    }

    let mut workers = JoinSet::new();
    let privacy_worker = privacy::Worker {
        pool: state.db.clone(),
        cache: state.cache.clone(),
        storage: storage.clone(),
        notifications: Arc::new(server::privacy_ports::NotificationPort),
    };
    workers.spawn(async move {
        privacy::run(privacy_worker).await;
        "privacy request worker"
    });

    let retention_pool = state.db.clone();
    let retention_notifications = Arc::new(server::retention_ports::NotificationPort)
        as Arc<dyn retention::application::NotificationScrubber>;
    workers.spawn(async move {
        retention::run(retention_pool, retention_notifications, storage.clone()).await;
        "retention worker"
    });

    workers.spawn(async move {
        let _ = delivery_worker.await;
        "delivery worker"
    });
    workers.spawn(async move {
        let _ = password_reset_delivery_worker.await;
        "password reset delivery worker"
    });
    workers.spawn(async move {
        let _ = login_lockout_notification_worker.await;
        "login lockout notification worker"
    });
    workers.spawn(async move {
        let _ = notification_email_worker.await;
        "notification email worker"
    });
    workers.spawn(async move {
        let _ = escalation_worker.await;
        "escalation worker"
    });
    workers.spawn(async move {
        let _ = sla_sweeper.await;
        "SLA sweeper"
    });
    workers.spawn(async move {
        let _ = agent_responder_worker.await;
        "agent responder worker"
    });
    workers.spawn(async move {
        let _ = widget_session_sweeper.await;
        "widget session sweeper"
    });
    workers.spawn(async move {
        let _ = session_retention_sweeper.await;
        "session retention sweeper"
    });
    workers.spawn(async move {
        let _ = tool_expiry_sweeper.await;
        "tool expiry sweeper"
    });
    workers.spawn(async move {
        let _ = knowledge_indexer_worker.await;
        "knowledge indexer worker"
    });
    workers.spawn(async move {
        let _ = notifications_worker.await;
        "notifications worker"
    });
    workers.spawn(async move {
        let _ = billing_provider_events_worker.await;
        "billing provider event worker"
    });
    workers.spawn(async move {
        let _ = billing_reminder_worker.await;
        "billing reminder worker"
    });
    if let Some(handle) = deleted_tenant_cancellation_worker {
        workers.spawn(async move {
            let _ = handle.await;
            "billing deleted-tenant cancellation worker"
        });
    }
    workers.spawn(async move {
        let _ = notification_retention_sweeper.await;
        "notification retention sweeper"
    });
    workers.spawn(async move {
        let _ = integration_retention_sweeper.await;
        "integration retention sweeper"
    });
    for (name, handle) in whatsapp_workers {
        workers.spawn(async move {
            let _ = handle.await;
            name
        });
    }
    workers
}

/// Resolves when the process is told to stop. Readiness fails first and the server keeps
/// accepting for `drain_delay` so a load balancer can notice; only then does the graceful drain of
/// requests in flight begin (`server::shutdown`).
// Installing the signal handlers happens once, at startup; without them the process could not be
// stopped gracefully, so it fails here instead.
#[allow(clippy::expect_used)]
async fn shutdown_signal(draining: Arc<std::sync::atomic::AtomicBool>, drain_delay: Duration) {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl-C handler");
    };

    #[cfg(unix)]
    let sigterm = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let sigterm = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = sigterm => {},
    }

    tracing::info!("shutdown signal received");
    server::shutdown::drain_readiness(&draining, drain_delay).await;
    tracing::info!("starting graceful shutdown");
}

/// `server migrate`: applies the embedded migrations as the schema owner and returns the process
/// exit code. Reads only `MIGRATION_DATABASE_URL`; there is deliberately no fallback to
/// `DATABASE_URL`, which points at `app_runtime` and cannot run DDL.
async fn migrate() -> i32 {
    let url = match std::env::var("MIGRATION_DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => {
            eprintln!(
                "migration failed: MIGRATION_DATABASE_URL is not set. Point it at the app_owner \
                 role (see docs/configuration.md); DATABASE_URL is the runtime role and cannot \
                 change the schema."
            );
            return 1;
        }
    };
    let pool = db::lazy_pool(&url, 1, Duration::from_secs(30));
    match db::run_migrations(&pool).await {
        Ok(()) => {
            println!("migrations applied");
            0
        }
        Err(e) => {
            eprintln!("migration failed: {e}");
            1
        }
    }
}

/// `server audit verify`: read-only chain scan using the migration connection as app_owner,
/// switching to app_platform inside each repeatable-read snapshot. It loads no application config.
async fn verify_audit(args: &[String]) -> i32 {
    let mut checkpoint_mode = false;
    let mut incomplete = false;
    let mut checkpoints = Vec::new();
    let mut args_iter = args.iter();
    while let Some(argument) = args_iter.next() {
        match argument.as_str() {
            "--checkpoints" if args_iter.next().is_some_and(|value| value == "-") => {
                checkpoint_mode = true;
            }
            "--incomplete" => incomplete = true,
            _ => {
                eprintln!("usage: server audit verify [--checkpoints -] [--incomplete]");
                return 2;
            }
        }
    }
    if checkpoint_mode {
        use std::io::Read;
        let mut input = String::new();
        if std::io::stdin().read_to_string(&mut input).is_err() {
            eprintln!("audit checkpoint input could not be read; running local scan only");
            incomplete = true;
        } else {
            for (index, line) in input.lines().enumerate() {
                let parsed = parse_audit_checkpoint(line);
                match parsed {
                    Some(checkpoint) => checkpoints.push(checkpoint),
                    None => {
                        eprintln!(
                            "malformed audit checkpoint line {}; running available checks",
                            index + 1
                        );
                        incomplete = true;
                    }
                }
            }
            if checkpoints.is_empty() {
                eprintln!("no usable audit checkpoints; running local scan only");
                incomplete = true;
            }
        }
    }
    let url = match std::env::var("MIGRATION_DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => {
            eprintln!("audit verification could not run: MIGRATION_DATABASE_URL is not set");
            return 2;
        }
    };
    let pool = db::lazy_pool(&url, 1, Duration::from_secs(30));
    let result = if checkpoint_mode {
        audit::verify::verify_with_checkpoints(&pool, &checkpoints).await
    } else {
        audit::verify::verify_chains(&pool).await
    };
    match result {
        Ok(broken) if broken.is_empty() => {
            if incomplete {
                eprintln!(
                    "audit verification incomplete; local scan finished without reported breaks"
                );
                audit::verify::exit_code(None)
            } else {
                println!("audit chain verification passed");
                audit::verify::exit_code(Some(0))
            }
        }
        Ok(broken) => {
            for issue in &broken {
                println!(
                    "chain={} seq={} audit_row_id={} reason={}",
                    issue.chain_key,
                    issue
                        .seq
                        .map_or_else(|| "none".to_owned(), |seq| seq.to_string()),
                    issue
                        .audit_row_id
                        .map_or_else(|| "none".to_owned(), |id| id.to_string()),
                    issue.reason,
                );
            }
            if incomplete {
                audit::verify::EXIT_BROKEN_INCOMPLETE
            } else {
                audit::verify::exit_code(Some(broken.len()))
            }
        }
        Err(error) => {
            for issue in &error.broken {
                println!(
                    "chain={} seq={} audit_row_id={} reason={}",
                    issue.chain_key,
                    issue
                        .seq
                        .map_or_else(|| "none".to_owned(), |seq| seq.to_string()),
                    issue
                        .audit_row_id
                        .map_or_else(|| "none".to_owned(), |id| id.to_string()),
                    issue.reason,
                );
            }
            eprintln!("audit verification could not run: {}", error.source);
            if error.broken.is_empty() {
                audit::verify::exit_code(None)
            } else {
                audit::verify::EXIT_BROKEN_INCOMPLETE
            }
        }
    }
}

fn parse_audit_checkpoint(line: &str) -> Option<audit::verify::ChainCheckpoint> {
    let mut fields = line.split(',');
    let chain_key = uuid::Uuid::parse_str(fields.next()?).ok()?;
    let last_seq = fields.next()?.parse::<i64>().ok()?;
    let hash_hex = fields.next()?;
    if fields.next().is_some()
        || last_seq <= 0
        || hash_hex.len() != 64
        || !hash_hex.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let last_hash = hash_hex
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let digits = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(digits, 16).ok()
        })
        .collect::<Option<Vec<_>>>()?;
    Some(audit::verify::ChainCheckpoint {
        chain_key,
        last_seq,
        last_hash,
    })
}

const SECRETS_USAGE: &str = "usage: server secrets <action>\n\
  reencrypt                  seal secrets still under the earlier single key with envelope encryption\n\
  rewrap                     wrap data keys again under each tenant's active key\n\
  rotate-kek <tenant-id|platform>  start a new key version for a tenant or the platform\n\
  rewrap-keks                wrap every key under the current root key\n\
Runs as the application role (DATABASE_URL) with the same keys as the server. See the runbook.";

/// `server secrets <action>`: maintenance of sealed tenant secrets (ADR-014, MOH-33). Returns the
/// process exit code: 0 when the action finished with nothing left undone, 1 otherwise.
async fn secrets_command(args: &[String]) -> i32 {
    let config = match AppConfig::from_env_for_maintenance() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Config error: {e}");
            return 1;
        }
    };
    let pool = db::lazy_pool(
        &config.database_url,
        2,
        Duration::from_millis(config.db_acquire_timeout_ms),
    );
    let action = args.first().map(String::as_str);
    match action {
        Some(name @ ("reencrypt" | "rewrap")) => {
            let op = if name == "reencrypt" {
                server::secret_maintenance::Op::Reencrypt
            } else {
                server::secret_maintenance::Op::Rewrap
            };
            match server::secret_maintenance::run(&pool, &config, op).await {
                Ok(report) => {
                    println!(
                        "{name}: scanned {}, changed {}, changed while running {}, failed {}",
                        report.scanned, report.changed, report.raced, report.failed
                    );
                    if report.failed > 0 {
                        eprintln!(
                            "{} secret(s) could not be moved; see the log",
                            report.failed
                        );
                        1
                    } else {
                        0
                    }
                }
                Err(e) => {
                    eprintln!("{name} failed: {e}");
                    1
                }
            }
        }
        Some("rotate-kek") => {
            let target = args.get(1).map(String::as_str);
            let tenant = match target {
                Some("platform") => None,
                Some(id) => match uuid::Uuid::parse_str(id) {
                    Ok(id) => Some(id),
                    Err(_) => {
                        eprintln!("{SECRETS_USAGE}");
                        return 1;
                    }
                },
                None => {
                    eprintln!("{SECRETS_USAGE}");
                    return 1;
                }
            };
            match server::secret_maintenance::rotate_kek(&pool, &config, tenant).await {
                Ok(version) => {
                    println!("new key version {version}; run `server secrets rewrap` next");
                    0
                }
                Err(e) => {
                    eprintln!("rotate-kek failed: {e}");
                    1
                }
            }
        }
        Some("rewrap-keks") => {
            match server::secret_maintenance::rewrap_keks(&pool, &config).await {
                Ok(moved) => {
                    println!("rewrap-keks: {moved} key(s) moved to the current root key");
                    0
                }
                Err(e) => {
                    eprintln!("rewrap-keks failed: {e}");
                    1
                }
            }
        }
        _ => {
            eprintln!("{SECRETS_USAGE}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_input_rejects_malformed_fields() {
        let valid = "00000000-0000-0000-0000-000000000001,2,0000000000000000000000000000000000000000000000000000000000000000";
        assert!(parse_audit_checkpoint(valid).is_some());
        assert!(parse_audit_checkpoint(
            "not-a-uuid,2,0000000000000000000000000000000000000000000000000000000000000000"
        )
        .is_none());
        assert!(parse_audit_checkpoint("00000000-0000-0000-0000-000000000001,0,0000000000000000000000000000000000000000000000000000000000000000").is_none());
        assert!(parse_audit_checkpoint("00000000-0000-0000-0000-000000000001,2,xyz").is_none());
        assert!(parse_audit_checkpoint(&format!(
            "00000000-0000-0000-0000-000000000001,2,+{}",
            "0".repeat(63)
        ))
        .is_none());
    }

    #[test]
    fn only_worker_mode_requires_shared_storage() {
        for mode in [
            RunMode::Api,
            RunMode::Gateway,
            RunMode::Worker,
            RunMode::All,
        ] {
            assert!(validate_worker_storage(mode, StorageKind::S3).is_ok());
            assert_eq!(
                validate_worker_storage(mode, StorageKind::InMemory).is_err(),
                mode == RunMode::Worker,
                "{mode} with in-memory storage"
            );
        }
    }
}
