//! One outbound host SMS per guest process. Host consent and transport are
//! frontend services. An in-flight request never becomes checkpoint state.

pub struct Message {
    pub number: String,
    pub text: String,
}

impl Message {
    pub fn new(number: String, text: String) -> Option<Self> {
        let digits = number.strip_prefix('+').unwrap_or(&number);
        if !(1..=20).contains(&digits.len())
            || !digits.bytes().all(|byte| byte.is_ascii_digit())
            || text.trim().is_empty()
            || text.encode_utf16().count() > 160
            || text
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
        {
            return None;
        }
        Some(Self { number, text })
    }
}

/// Dropping an operation cancels an unanswered prompt. An already-submitted
/// message belongs to the host transport and cannot be recalled.
pub trait Operation: Send {
    /// Pending consent or host result, then the final submission status.
    fn poll(&mut self) -> Option<Outcome>;
}

#[derive(Clone, Copy)]
pub enum Outcome {
    Submitted,
    Cancelled,
    Failed,
}

pub struct Pending {
    pub caller: (usize, u32, u32),
    pub operation: Box<dyn Operation>,
    pub deadline: std::time::Instant,
    pub requires_host_radio: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_request_requires_a_bounded_literal_number_and_text() {
        assert!(Message::new("+33123456789".into(), "Bonjour".into()).is_some());
        assert!(Message::new("123;456".into(), "Bonjour".into()).is_none());
        assert!(Message::new("+".into(), "Bonjour".into()).is_none());
        assert!(Message::new("123".into(), " ".into()).is_none());
        assert!(Message::new("123".into(), "😀".repeat(81)).is_none());
    }
}
