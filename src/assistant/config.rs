//! Secret loading for the voice assistant.
//!
//! API keys are deliberately NOT part of [`crate::config::Config`] and are
//! never accepted from the process environment: they live in
//! `/data/capsula/config/assistant.env` with mode `0600` (docs/assistant.md).

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

use crate::config::Config;
use crate::error::{CapError, CapResult};

#[derive(Debug, Clone)]
pub struct AssistantKeys {
    /// Single Deepgram token, used for both STT and TTS.
    pub deepgram: String,
    /// LLM key (`LLM_API_KEY`).
    pub llm: String,
}

/// Parse `KEY=value` with optional `export`, quotes and trailing comments.
fn parse_env(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((key, value)) = line.split_once('=') else {
            tracing::debug!("assistant.env line without '=' ignored");
            continue;
        };
        let key = key.trim();
        let mut value = value.trim();
        // Drop a trailing comment before unquoting: `'key' # note` ends with
        // 'e', so quote detection must run on the trimmed value.
        if let Some(pos) = value.find(" #") {
            value = value[..pos].trim_end();
        }
        if value.len() >= 2 {
            let first = value.as_bytes()[0] as char;
            let last = value.as_bytes()[value.len() - 1] as char;
            if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
                value = &value[1..value.len() - 1];
            }
        }
        if !key.is_empty() && !value.is_empty() {
            out.insert(key.to_string(), value.to_string());
        }
    }
    out
}

/// Read keys from the operator-owned file. Missing/empty keys are a config
/// error: the daemon logs it and leaves `long_press` in its legacy UI mode.
pub fn load_keys(cfg: &Config) -> CapResult<AssistantKeys> {
    let path = cfg.assistant_env_file();
    let text = std::fs::read_to_string(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CapError::Config(format!(
                "assistant keys file missing: {} (see docs/assistant.md)",
                path.display()
            ))
        } else {
            CapError::Config(format!("cannot read {}: {e}", path.display()))
        }
    })?;

    if let Ok(meta) = std::fs::metadata(&path) {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                mode = format!("{mode:o}"),
                "assistant.env is group/world accessible; expected mode 0600"
            );
        }
    }

    let env = parse_env(&text);
    let deepgram = env.get("DEEPGRAM_API_KEY").cloned().unwrap_or_default();
    let llm = env.get("LLM_API_KEY").cloned().unwrap_or_default();

    if deepgram.is_empty() || llm.is_empty() {
        return Err(CapError::Config(format!(
            "{} must define DEEPGRAM_API_KEY and LLM_API_KEY",
            path.display()
        )));
    }
    Ok(AssistantKeys { deepgram, llm })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_handles_export_quotes_and_comments() {
        let env = parse_env(
            "# keys\nexport DEEPGRAM_API_KEY=\"dg-test\"\nLLM_API_KEY='ds-test' # comment\n",
        );
        assert_eq!(env.get("DEEPGRAM_API_KEY").unwrap(), "dg-test");
        assert_eq!(env.get("LLM_API_KEY").unwrap(), "ds-test");
    }

    #[test]
    fn missing_keys_file_is_a_clean_config_error() {
        let cfg = Config {
            data_dir: std::env::temp_dir().join(format!(
                "capsula-assistant-keys-test-{}",
                std::process::id()
            )),
            ..Config::default()
        };
        assert!(matches!(load_keys(&cfg), Err(CapError::Config(_))));
    }

    #[test]
    fn keys_use_only_the_current_names() {
        let path =
            std::env::temp_dir().join(format!("capsula-assistant-keys-{}.env", std::process::id()));
        std::fs::write(&path, "DEEPGRAM_API_KEY=dg\nLLM_API_KEY=llm\n").unwrap();
        let cfg = Config {
            assistant_env_path: path.clone(),
            ..Config::default()
        };
        let keys = load_keys(&cfg).unwrap();
        assert_eq!(keys.deepgram, "dg");
        assert_eq!(keys.llm, "llm");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn old_key_names_are_not_accepted() {
        let path = std::env::temp_dir().join(format!(
            "capsula-assistant-old-keys-{}.env",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "DEEPGRAM_STT_API_KEY=stt\nDEEPGRAM_TTS_API_KEY=tts\nDEEPSEEK_API_KEY=ds\n",
        )
        .unwrap();
        let cfg = Config {
            assistant_env_path: path.clone(),
            ..Config::default()
        };
        assert!(matches!(load_keys(&cfg), Err(CapError::Config(_))));
        let _ = std::fs::remove_file(&path);
    }
}
