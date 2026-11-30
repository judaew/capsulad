//! Local and zoned clock facts for the assistant.
//!
//! Facts are digits in the prompt context; the model writes them as words for
//! TTS according to the system prompt.

use chrono::Utc;
use chrono_tz::Tz;

use crate::error::{CapError, CapResult};

/// One compact line added to the system prompt on every turn.
pub fn local_context_line() -> String {
    let now = chrono::Local::now();
    format!(
        "Current local date and time: {} ({}), {}.",
        now.format("%Y-%m-%d"),
        now.format("%A"),
        now.format("%H:%M")
    )
}

/// Fact for the device local time zone, used when the model omits a time zone
/// and still needs a second call to formulate the answer.
pub fn local_fact(want_date: bool) -> String {
    let now = chrono::Local::now();
    if want_date {
        format!(
            "Current local date: {} ({}).",
            now.format("%Y-%m-%d"),
            now.format("%A")
        )
    } else {
        format!("Current local time: {}.", now.format("%H:%M"))
    }
}

/// Fact for a named IANA time zone supplied by the model.
pub fn zoned_fact(tz_name: &str, want_date: bool) -> CapResult<String> {
    let tz: Tz = tz_name
        .trim()
        .parse()
        .map_err(|_| CapError::Other(format!("unknown time zone '{tz_name}'")))?;
    let now = Utc::now().with_timezone(&tz);
    if want_date {
        Ok(format!(
            "Current date in {tz_name}: {} ({}).",
            now.format("%Y-%m-%d"),
            now.format("%A")
        ))
    } else {
        Ok(format!(
            "Current time in {tz_name}: {}.",
            now.format("%H:%M")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_context_has_date_weekday_and_time() {
        let line = local_context_line();
        assert!(line.starts_with("Current local date and time: "));
        assert!(line.contains('('));
        assert!(line.len() > 40);
    }

    #[test]
    fn local_fact_has_time_and_date_forms() {
        assert!(local_fact(false).starts_with("Current local time: "));
        assert!(local_fact(true).starts_with("Current local date: "));
    }

    #[test]
    fn zoned_fact_accepts_iana_names() {
        let time = zoned_fact("America/New_York", false).unwrap();
        assert!(time.contains("America/New_York"));
        let date = zoned_fact("Europe/Kyiv", true).unwrap();
        assert!(date.contains("Europe/Kyiv"));
        assert!(date.contains('('));
    }

    #[test]
    fn zoned_fact_rejects_unknown_names() {
        assert!(zoned_fact("Mars/Olympus", false).is_err());
    }
}
