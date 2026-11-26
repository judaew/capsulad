//! Tracing initialization (spec 6: structured logs, no secrets).
//!
//! `CAPSULA_LOG` selects the filter (default `info`); `RUST_LOG` is honored
//! when `CAPSULA_LOG` is not set.

pub fn init(default_level: &str) {
    use tracing_subscriber::EnvFilter;
    let filter = match std::env::var("CAPSULA_LOG") {
        Ok(v) if !v.trim().is_empty() => EnvFilter::new(v),
        _ => match std::env::var("RUST_LOG") {
            Ok(v) if !v.trim().is_empty() => EnvFilter::new(v),
            _ => EnvFilter::new(default_level),
        },
    };
    // CLI tools may run without a subscriber; daemon/CLIs call init() first.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_writer(std::io::stderr)
        .try_init();
}
