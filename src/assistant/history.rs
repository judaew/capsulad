//! Dialog memory for the assistant: last N user/assistant pairs, reset after
//! an idle period. Kept in memory only — never written to disk.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn system(text: impl Into<String>) -> Message {
        Message {
            role: "system".into(),
            content: text.into(),
        }
    }

    pub fn user(text: impl Into<String>) -> Message {
        Message {
            role: "user".into(),
            content: text.into(),
        }
    }

    pub fn assistant(text: impl Into<String>) -> Message {
        Message {
            role: "assistant".into(),
            content: text.into(),
        }
    }
}

pub struct History {
    max_pairs: usize,
    idle: Duration,
    entries: Vec<Message>,
    last_activity: Instant,
}

impl History {
    pub fn new(max_pairs: usize, idle_minutes: u64) -> History {
        History::with_idle(
            max_pairs,
            Duration::from_secs(idle_minutes.saturating_mul(60)),
        )
    }

    pub fn with_idle(max_pairs: usize, idle: Duration) -> History {
        History {
            max_pairs,
            idle,
            entries: Vec::new(),
            last_activity: Instant::now(),
        }
    }

    /// Drop the dialog when nobody spoke for longer than `idle`.
    pub fn maybe_reset(&mut self) -> bool {
        if self.last_activity.elapsed() >= self.idle && !self.entries.is_empty() {
            self.entries.clear();
            self.last_activity = Instant::now();
            return true;
        }
        false
    }

    pub fn note_activity(&mut self) {
        self.last_activity = Instant::now();
    }

    /// Append one exchange, keeping at most `max_pairs` complete pairs.
    pub fn add_exchange(&mut self, user: &str, assistant: &str) {
        if user.trim().is_empty() || assistant.trim().is_empty() {
            return;
        }
        self.entries.push(Message::user(user));
        self.entries.push(Message::assistant(assistant));
        let keep = self.max_pairs.saturating_mul(2);
        if self.entries.len() > keep {
            let drop = self.entries.len() - keep;
            self.entries.drain(..drop);
        }
        self.note_activity();
    }

    /// Full request payload: system prompt followed by the remembered dialog.
    pub fn messages(&self, system: &str) -> Vec<Message> {
        let mut out = Vec::with_capacity(self.entries.len() + 1);
        out.push(Message::system(system));
        out.extend(self.entries.iter().cloned());
        out
    }

    /// Payload for a live intent turn. The current question must be included
    /// here: `add_exchange` only runs *after* the model answered, so relying on
    /// the stored dialog alone makes the model answer the previous question.
    ///
    /// Previous answers are passed as plain context inside one user message.
    /// Putting them in the `assistant` role teaches the model to continue in
    /// prose instead of returning the JSON envelope required by the intent
    /// prompt.
    pub fn messages_with_current(&self, system: &str, current: &str) -> Vec<Message> {
        let mut context = String::new();
        if !self.entries.is_empty() {
            context.push_str(
                "Previous dialogue (context only; these are spoken answers, not output examples):\n",
            );
            for entry in &self.entries {
                let speaker = if entry.role == "assistant" {
                    "Assistant"
                } else {
                    "User"
                };
                context.push_str(speaker);
                context.push_str(": ");
                context.push_str(&entry.content);
                context.push('\n');
            }
        }
        context.push_str("Current request: ");
        context.push_str(current);
        context.push_str("\nReply with one JSON envelope only.");
        vec![Message::system(system), Message::user(context)]
    }

    pub fn pairs(&self) -> usize {
        self.entries.len() / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_last_pairs() {
        let mut h = History::new(2, 15);
        for i in 0..4 {
            h.add_exchange(&format!("u{i}"), &format!("a{i}"));
        }
        assert_eq!(h.pairs(), 2);
        let messages = h.messages("system");
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0].role, "system");
        assert_eq!(messages[0].content, "system");
        assert_eq!(messages[1].content, "u2");
        assert_eq!(messages[4].content, "a3");
    }

    #[test]
    fn live_turn_keeps_history_as_context_only() {
        let mut h = History::new(8, 15);
        h.add_exchange("old question", "old answer");
        let messages = h.messages_with_current("system", "new question");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "system");
        assert_eq!(messages[0].content, "system");
        assert_eq!(messages[1].role, "user");
        let user = &messages[1].content;
        assert!(user.contains("User: old question"));
        assert!(user.contains("Assistant: old answer"));
        assert!(user.contains("Current request: new question"));
        assert!(user.ends_with("Reply with one JSON envelope only."));
        // History is unchanged until the exchange completes.
        assert_eq!(h.pairs(), 1);
    }

    #[test]
    fn live_turn_without_history_has_only_current_request() {
        let h = History::new(8, 15);
        let messages = h.messages_with_current("system", "new question");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].role, "user");
        assert_eq!(
            messages[1].content,
            "Current request: new question\nReply with one JSON envelope only."
        );
    }

    #[test]
    fn idle_resets_the_dialog() {
        let mut h = History::with_idle(8, Duration::from_millis(20));
        h.add_exchange("old", "answer");
        assert!(!h.maybe_reset());
        std::thread::sleep(Duration::from_millis(30));
        assert!(h.maybe_reset());
        assert_eq!(h.pairs(), 0);
    }

    #[test]
    fn empty_exchanges_are_ignored() {
        let mut h = History::new(8, 15);
        h.add_exchange("", "x");
        h.add_exchange("y", "  ");
        assert_eq!(h.pairs(), 0);
    }
}
