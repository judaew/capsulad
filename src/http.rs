//! Small shared HTTP helpers (crate-internal).

use std::time::Duration;

use crate::error::CapError;

/// Build a `ureq` agent with a global timeout, keeping non-2xx bodies for diagnostics.
pub(crate) fn agent(timeout_s: u64) -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(timeout_s.max(1))))
        // Keep the response body for 4xx/5xx so the real API error reaches the
        // log. Keys are never in the body; only the provider's message is.
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

/// Flatten a non-2xx body to one line and truncate it so a malformed upstream
/// response cannot flood the log.
pub(crate) fn status_error(context: &str, status: u16, body: &[u8], limit: usize) -> CapError {
    let text = String::from_utf8_lossy(body);
    let flat: String = text
        .trim()
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .take(limit)
        .collect();
    CapError::Other(format!("{context}: HTTP {status}: {flat}"))
}
