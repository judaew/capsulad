//! HTTPS clients for Deepgram STT/TTS and the DeepSeek chat endpoint.
//!
//! All calls are blocking on purpose: the orchestrator runs them inside
//! `spawn_blocking`. `ureq` is built with rustls only — no native-tls/OpenSSL
//! in the cross-compiled image.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::assistant::config::AssistantKeys;
use crate::assistant::history::Message;
use crate::config::Config;
use crate::error::{CapError, CapResult};

/// Words below this confidence are marked as uncertain for the LLM.
/// Deepgram recommends 0.65 as a high-precision error detector.
const LOW_CONFIDENCE: f64 = 0.65;

/// Deepgram transcript plus an LLM-facing copy with uncertain words marked.
#[derive(Debug, Clone)]
pub struct Transcription {
    /// Clean transcript, safe to store in dialogue history.
    pub text: String,
    /// Transcript with `[word(0.42)]` markers for low-confidence words.
    pub annotated: String,
    /// Deepgram request id, useful when debugging one recognition.
    pub request_id: Option<String>,
}

#[derive(Clone)]
pub struct AssistantClient {
    cfg: Arc<Config>,
    keys: Arc<AssistantKeys>,
    stt: ureq::Agent,
    llm: ureq::Agent,
    tts: ureq::Agent,
}

fn agent(timeout: u64) -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(timeout.max(1))))
        // Keep the response body for 4xx/5xx so the real API error reaches the
        // log. Keys are never in the body; only the provider's message is.
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

fn stt_url(cfg: &Config) -> String {
    format!(
        "{}?model={}&language={}&smart_format=true",
        cfg.assistant_stt_url, cfg.assistant_stt_model, cfg.assistant_stt_language
    )
}

fn tts_url(cfg: &Config) -> String {
    format!(
        "{}?model={}&encoding=mp3&expressivity=2",
        cfg.assistant_tts_url, cfg.assistant_tts_model
    )
}

fn chat_body(
    model: &str,
    messages: &[Message],
    max_tokens: u32,
    temperature: f64,
) -> CapResult<Vec<u8>> {
    #[derive(Serialize)]
    struct ChatRequest<'a> {
        model: &'a str,
        messages: &'a [Message],
        max_tokens: u32,
        temperature: f64,
        top_p: f64,
        stream: bool,
        thinking: ThinkingToggle,
    }
    #[derive(Serialize)]
    struct ThinkingToggle {
        #[serde(rename = "type")]
        kind: &'static str,
    }

    // DeepSeek enables thinking by default; it must be disabled explicitly.
    // Intent extraction uses a low temperature for a stable JSON envelope.
    let request = ChatRequest {
        model,
        messages,
        max_tokens,
        temperature,
        top_p: 0.95,
        stream: false,
        thinking: ThinkingToggle { kind: "disabled" },
    };
    Ok(serde_json::to_vec(&request)?)
}

/// Build the clean transcript and the LLM-facing copy from a Deepgram response.
/// `punctuated_word` is preferred so smart formatting stays in the marked text.
fn parse_transcript(json: &serde_json::Value) -> (String, String, Option<String>) {
    let alternative = &json["results"]["channels"][0]["alternatives"][0];
    let text = alternative["transcript"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let request_id = json["metadata"]["request_id"].as_str().map(str::to_string);
    let Some(words) = alternative["words"].as_array() else {
        return (text.clone(), text, request_id);
    };

    let mut annotated = String::new();
    for word in words {
        let Some(token) = word["punctuated_word"]
            .as_str()
            .or_else(|| word["word"].as_str())
            .filter(|token| !token.is_empty())
        else {
            continue;
        };
        if !annotated.is_empty() {
            annotated.push(' ');
        }
        let confidence = word["confidence"].as_f64();
        if confidence.is_some_and(|value| value < LOW_CONFIDENCE) {
            annotated.push('[');
            annotated.push_str(token);
            annotated.push('(');
            annotated.push_str(&format!("{:.2}", confidence.unwrap_or(0.0)));
            annotated.push_str(")]");
        } else {
            annotated.push_str(token);
        }
    }
    (text, annotated, request_id)
}

impl AssistantClient {
    pub fn new(cfg: Arc<Config>, keys: Arc<AssistantKeys>) -> AssistantClient {
        AssistantClient {
            stt: agent(cfg.assistant_stt_timeout_s),
            llm: agent(cfg.assistant_llm_timeout_s),
            tts: agent(cfg.assistant_tts_timeout_s),
            cfg,
            keys,
        }
    }

    fn http_error(context: &str, e: ureq::Error) -> CapError {
        CapError::Other(format!("{context}: {e}"))
    }

    /// Provider diagnostics for a non-2xx response. The body is flattened and
    /// truncated so a malformed upstream response cannot flood the log.
    fn status_error(context: &str, status: u16, body: &[u8]) -> CapError {
        let text = String::from_utf8_lossy(body);
        let flat: String = text
            .trim()
            .chars()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .take(600)
            .collect();
        CapError::Other(format!("{context}: HTTP {status}: {flat}"))
    }

    /// Transcribe a WAV body. `sample_rate` is only used for logging here: it
    /// is already encoded in the WAV header. Empty transcript is a valid (but
    /// unusable) result, handled by the caller. Low-confidence words are
    /// marked only in `annotated`, never in `text`.
    pub fn transcribe(&self, wav: &[u8], sample_rate: u32) -> CapResult<Transcription> {
        let url = stt_url(&self.cfg);
        tracing::debug!(%url, sample_rate, bytes = wav.len(), "Deepgram STT request");
        let response = self
            .stt
            .post(&url)
            .header("Authorization", format!("Token {}", self.keys.deepgram))
            .header("Content-Type", "audio/wav")
            .send(wav)
            .map_err(|e| Self::http_error("Deepgram STT", e))?;
        let status = response.status().as_u16();
        let body = response
            .into_body()
            .read_to_vec()
            .map_err(|e| Self::http_error("Deepgram STT body", e))?;
        if !(200..300).contains(&status) {
            return Err(Self::status_error("Deepgram STT", status, &body));
        }
        let json: serde_json::Value = serde_json::from_slice(&body)?;
        let (text, annotated, request_id) = parse_transcript(&json);
        tracing::debug!(
            request_id = request_id.as_deref().unwrap_or(""),
            transcript = %text,
            annotated = %annotated,
            "Deepgram STT parsed"
        );
        Ok(Transcription {
            text,
            annotated,
            request_id,
        })
    }

    /// OpenAI-compatible chat completion. Thinking is disabled explicitly.
    /// Only `message.content` is read — provider reasoning is never spoken.
    pub fn complete(&self, messages: &[Message]) -> CapResult<String> {
        let started = Instant::now();
        let model = self.cfg.assistant_llm_model.trim();
        let text = self.chat(
            &self.cfg.assistant_llm_url,
            &self.keys.llm,
            model,
            messages,
            2048,
            1.0,
        )?;
        tracing::info!(
            provider = "LLM",
            model,
            thinking = false,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "LLM answer"
        );
        Ok(text)
    }

    /// First assistant call: select an intent, extract slots and provide a
    /// short reply in the language of the system prompt. One compact call,
    /// no provider tool schemas.
    pub fn complete_intent(&self, messages: &[Message]) -> CapResult<String> {
        let started = Instant::now();
        let model = self.cfg.assistant_llm_model.trim();
        let text = self.chat(
            &self.cfg.assistant_llm_url,
            &self.keys.llm,
            model,
            messages,
            256,
            0.2,
        )?;
        tracing::info!(
            provider = "LLM",
            model,
            thinking = false,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "LLM intent envelope"
        );
        Ok(text)
    }

    /// Second assistant call for tool results: formulate the spoken answer
    /// from a known fact, in the language of the system prompt.
    pub fn complete_reply(&self, system: &str, question: &str, fact: &str) -> CapResult<String> {
        let started = Instant::now();
        let model = self.cfg.assistant_llm_model.trim();
        let system_text = format!(
            "{system}\nWrite numbers, dates and units as words, never digits. Do not use markup or quotation marks."
        );
        let messages = vec![
            Message::system(system_text),
            Message::user(format!(
                "The user said: {question}\nThe tool returned: {fact}\nAnswer with one short spoken sentence."
            )),
        ];
        let text = self.chat(
            &self.cfg.assistant_llm_url,
            &self.keys.llm,
            model,
            &messages,
            128,
            0.7,
        )?;
        tracing::info!(
            provider = "LLM",
            model,
            thinking = false,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "LLM tool reply"
        );
        Ok(text)
    }

    /// One OpenAI-compatible chat request. DeepSeek explicitly disables its
    /// default thinking mode.
    fn chat(
        &self,
        url: &str,
        key: &str,
        model: &str,
        messages: &[Message],
        max_tokens: u32,
        temperature: f64,
    ) -> CapResult<String> {
        #[derive(Deserialize)]
        struct ChatResponse {
            choices: Vec<ChatChoice>,
        }
        #[derive(Deserialize)]
        struct ChatChoice {
            message: ChatMessage,
        }
        #[derive(Deserialize)]
        struct ChatMessage {
            content: Option<String>,
        }

        let body = chat_body(model, messages, max_tokens, temperature)?;
        tracing::debug!(provider = "DeepSeek", model, thinking = false, %url, "LLM chat request");
        let response = self
            .llm
            .post(url)
            .header("Authorization", format!("Bearer {key}"))
            .header("Content-Type", "application/json")
            .send(&body)
            .map_err(|e| Self::http_error("DeepSeek", e))?;
        let status = response.status().as_u16();
        let raw = response
            .into_body()
            .read_to_vec()
            .map_err(|e| Self::http_error("DeepSeek", e))?;
        if !(200..300).contains(&status) {
            return Err(Self::status_error("DeepSeek", status, &raw));
        }
        let parsed: ChatResponse = serde_json::from_slice(&raw)?;
        let content = parsed
            .choices
            .first()
            .and_then(|c| c.message.content.as_deref())
            .unwrap_or("")
            .trim()
            .to_string();
        if content.is_empty() {
            return Err(CapError::Other("DeepSeek returned an empty answer".into()));
        }
        Ok(content)
    }

    /// Deepgram Flux TTS (English Hannah by default); returns raw MP3.
    pub fn synthesize(&self, text: &str) -> CapResult<Vec<u8>> {
        let url = tts_url(&self.cfg);
        let body = serde_json::to_vec(&serde_json::json!({ "text": text }))?;
        tracing::debug!(%url, chars = text.chars().count(), "Deepgram TTS request");
        let response = self
            .tts
            .post(&url)
            .header("Authorization", format!("Token {}", self.keys.deepgram))
            .header("Content-Type", "application/json")
            .send(&body)
            .map_err(|e| Self::http_error("Deepgram TTS", e))?;
        let status = response.status().as_u16();
        let mp3 = response
            .into_body()
            .read_to_vec()
            .map_err(|e| Self::http_error("Deepgram TTS body", e))?;
        if !(200..300).contains(&status) {
            return Err(Self::status_error("Deepgram TTS", status, &mp3));
        }
        if mp3.is_empty() {
            return Err(CapError::Other("Deepgram TTS returned no audio".into()));
        }
        Ok(mp3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_build_without_native_tls() {
        let a = agent(30);
        // Agent is Clone and usable across spawn_blocking.
        let _b = a.clone();
    }

    #[test]
    fn deepgram_query_parameters_match_contract() {
        let cfg = Config::default();
        let stt = stt_url(&cfg);
        assert!(stt.contains("model=nova-3"));
        assert!(stt.contains("language=en"));
        assert!(stt.contains("smart_format=true"));
        assert!(!stt.contains("language=multi"));
        assert!(!stt.contains("language_hint"));

        let tts = tts_url(&cfg);
        assert!(tts.contains("model=flux-hannah-en"));
        assert!(tts.contains("encoding=mp3"));
        assert!(tts.contains("expressivity=2"));
    }

    #[test]
    fn stt_response_marks_low_confidence_words_only_in_annotated_copy() {
        let response = serde_json::json!({
            "metadata": { "request_id": "req-1" },
            "results": {
                "channels": [{
                    "alternatives": [{
                        "transcript": "set volume to plugs",
                        "words": [
                            { "word": "set", "punctuated_word": "Set", "confidence": 0.99 },
                            { "word": "volume", "punctuated_word": "volume", "confidence": 0.97 },
                            { "word": "to", "punctuated_word": "to", "confidence": 0.95 },
                            { "word": "plugs", "punctuated_word": "plugs", "confidence": 0.42 }
                        ]
                    }]
                }]
            }
        });
        let (text, annotated, request_id) = parse_transcript(&response);
        assert_eq!(text, "set volume to plugs");
        assert_eq!(annotated, "Set volume to [plugs(0.42)]");
        assert_eq!(request_id.as_deref(), Some("req-1"));
    }

    #[test]
    fn stt_response_without_words_keeps_transcript_unchanged() {
        let response = serde_json::json!({
            "results": {
                "channels": [{
                    "alternatives": [{ "transcript": "hello" }]
                }]
            }
        });
        let (text, annotated, request_id) = parse_transcript(&response);
        assert_eq!(text, "hello");
        assert_eq!(annotated, "hello");
        assert!(request_id.is_none());
    }

    #[test]
    fn llm_defaults_use_deepseek() {
        let cfg = Config::default();
        assert_eq!(
            cfg.assistant_llm_url,
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(cfg.assistant_llm_model, "deepseek-flash");
    }

    #[test]
    fn llm_request_explicitly_disables_deepseek_thinking() {
        let messages: Vec<Message> = Vec::new();
        let body = chat_body("deepseek-flash", &messages, 2048, 1.0).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["model"], "deepseek-flash");
        assert_eq!(v["thinking"]["type"], "disabled");
        assert!(v.get("chat_template_kwargs").is_none());
        assert_eq!(v["max_tokens"], 2048);
        assert_eq!(v["temperature"], 1.0);

        let intent_body = chat_body("deepseek-flash", &messages, 256, 0.2).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&intent_body).unwrap();
        assert_eq!(v["max_tokens"], 256);
        assert_eq!(v["temperature"], 0.2);
        assert_eq!(v["thinking"]["type"], "disabled");
    }

    #[test]
    fn status_error_flattens_provider_body() {
        let e = AssistantClient::status_error("DeepSeek", 400, b"{\"error\":\"bad\nvalue\"}");
        match e {
            CapError::Other(text) => {
                assert_eq!(text, "DeepSeek: HTTP 400: {\"error\":\"bad value\"}")
            }
            other => panic!("unexpected error: {other}"),
        }
    }
}
