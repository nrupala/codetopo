// Copyright (C) 2026 2351485 ALBERTA INC.
// SPDX-License-Identifier: AGPL-3.0-or-later
// Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).

//! `codetopo-bridge` entry point.
//!
//! Startup is fail-fast, like the server's: a missing webhook secret,
//! price id, or claim key aborts before the listener is bound, because
//! a bridge that cannot verify signatures or cannot seal deliveries
//! must not look healthy while dropping purchases on the floor.
//!
//! The bridge opens the same `keys.db` the server reads (via the
//! server crate's own configuration, so the two processes cannot
//! disagree about the path), runs one sweep at startup, and then sweeps
//! every minute: due revocations and expired deliveries never wait for
//! the next purchase to be applied.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use codetopo_server::keys::KeyStore;
use tokio::net::TcpListener;

use codetopo_bridge::config::BridgeConfig;
use codetopo_bridge::http::{router, BridgeState};
use codetopo_bridge::mail::{KeyMailer, SmtpMailer};
use codetopo_bridge::service::{sweep, Policy};
use codetopo_bridge::store::BridgeStore;
use codetopo_bridge::BridgeError;

/// How often due revocations and expired deliveries are applied.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    if let Err(err) = runtime.block_on(run()) {
        // Crash capture (census C-3): a fatal run leaves its own
        // failure record before the process goes. Best-effort — the
        // writer sanitises the message and swallows its own errors.
        codetopo_server::crash::record_fatal(
            "codetopo-bridge",
            env!("CARGO_PKG_VERSION"),
            &codetopo_server::crash::data_dir_from_env(),
            &err.to_string(),
        );
        eprintln!("codetopo-bridge: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), BridgeError> {
    let config = BridgeConfig::from_env()?;
    // Crash capture (census C-3): from here on, a panic in this
    // process writes its own failure record under the data dir.
    codetopo_server::crash::install(
        "codetopo-bridge",
        env!("CARGO_PKG_VERSION"),
        config.data_dir.clone(),
    );
    tokio::fs::create_dir_all(&config.data_dir).await.map_err(|err| {
        BridgeError::Config(format!(
            "cannot create data dir {}: {err}",
            config.data_dir.display()
        ))
    })?;
    let keys = KeyStore::open(&config.keys_db_path)?;
    let store = BridgeStore::open(&config.keys_db_path)?;

    let startup = sweep(&store, &keys, now_unix_secs())?;
    if startup.revoked > 0 || startup.purged_deliveries > 0 {
        eprintln!(
            "codetopo-bridge: startup sweep revoked {} key(s), purged {} expired deliver(ies)",
            startup.revoked, startup.purged_deliveries
        );
    }

    // Key-delivery email (see `codetopo_bridge::mail`): configured
    // SMTP becomes the mailer; anything else — unconfigured, or a
    // configured from-address the transport cannot use — leaves the
    // bridge claim-page-only and says so in the log. Email trouble
    // must never stop the bridge from booting: purchases are the
    // bridge's job, email is a second delivery channel for them.
    let mailer: Option<Arc<dyn KeyMailer>> = match &config.mail {
        Some(mail_config) => match SmtpMailer::new(mail_config.clone()) {
            Ok(mailer) => {
                eprintln!(
                    "codetopo-bridge: key email enabled (smtp {}:{}, from {})",
                    mail_config.host, mail_config.port, mail_config.from
                );
                Some(Arc::new(mailer))
            }
            Err(err) => {
                eprintln!(
                    "codetopo-bridge: key email DISABLED — {err}; \
                     keys are delivered by the claim page only"
                );
                None
            }
        },
        None => {
            eprintln!(
                "codetopo-bridge: key email not configured (CODETOPO_SMTP_HOST unset); \
                 keys are delivered by the claim page only"
            );
            None
        }
    };

    // The metering log path: `CODETOPO_METERING_LOG` if set, else
    // `<data_dir>/metering.log`. This mirrors the server's own default
    // shape under its WorkingDirectory — the bridge and the server
    // agree on the file because they agree on the data dir, and the
    // bridge's own default names the same file the server writes when
    // it is not overridden.
    let metering_log = match std::env::var("CODETOPO_METERING_LOG") {
        Ok(value) if !value.trim().is_empty() => std::path::PathBuf::from(value.trim()),
        _ => config.data_dir.join("metering.log"),
    };
    let started_at = std::time::Instant::now();

    let diagnostics_enabled = config.operator_token.is_some();
    let state = Arc::new(BridgeState {
        store,
        keys,
        keys_db_path: config.keys_db_path.clone(),
        policy: Policy {
            price_id: config.price_id.clone(),
            plan: config.plan.clone(),
            guardrails_price_id: config.guardrails_price_id.clone(),
            claim_key: config.claim_key,
        },
        webhook_secret: config.webhook_secret.clone(),
        mailer,
        operator_token: config.operator_token.clone(),
        data_dir: config.data_dir.clone(),
        metering_log,
        bind: config.bind,
        started_at,
    });

    // The periodic sweep shares the state; the stores serialise
    // internally, so no additional locking is needed here.
    let sweep_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
        loop {
            ticker.tick().await;
            if let Err(err) = sweep(&sweep_state.store, &sweep_state.keys, now_unix_secs()) {
                eprintln!("codetopo-bridge: sweep failed: {err}");
            }
        }
    });

    let listener = TcpListener::bind(config.bind).await.map_err(|err| {
        BridgeError::Config(format!("cannot bind {}: {err}", config.bind))
    })?;
    eprintln!(
        "codetopo-bridge: listening on http://{} (key store {}, price {}, guardrails price {})",
        config.bind,
        config.keys_db_path.display(),
        config.price_id,
        config
            .guardrails_price_id
            .as_deref()
            .unwrap_or("not configured"),
    );
    eprintln!(
        "codetopo-bridge: diagnostics surface {} (operator token {})",
        if diagnostics_enabled { "enabled" } else { "disabled" },
        if diagnostics_enabled { "set" } else { "unset" },
    );
    axum::serve(listener, router(state))
        .await
        .map_err(|err| BridgeError::Config(format!("bridge stopped: {err}")))?;
    Ok(())
}

/// Current time as Unix seconds; 0 if the clock predates the epoch.
fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
