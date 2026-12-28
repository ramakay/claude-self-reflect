//! What the cards say of the duck: a dream's way to the agent, and what the agent answered.

/// What a card says of one dream's way to the agent.
#[derive(Clone, Debug, PartialEq)]
pub enum DuckStep {
    /// Why it has not started, in a few words.
    Waiting(&'static str),
    /// Seconds left, never under 0.
    Counting(f64),
    /// Nothing is typed: it goes with the person's next message.
    Handed,
    InPrompt,
    Expired,
    Cancelled,
    /// Taken back in the moment the agent got it.
    Gone,
    Sent,
    /// herdr did not confirm it.
    Unsure,
    /// What the agent answered: the verdict's word, its reason, and whether its receipt was found.
    Answered {
        verdict: &'static str,
        reason: String,
        changed: bool,
    },
}

impl DuckStep {
    pub fn ask_word(&self) -> &'static str {
        match self {
            Self::InPrompt => "In prompt",
            Self::Handed => "Queued",
            Self::Sent | Self::Gone => "Sent",
            Self::Unsure => "Not confirmed",
            Self::Answered { .. } => "Answered",
            _ => "Ask",
        }
    }
}

/// Why nothing goes by itself, for the mode card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuckMode {
    /// Not looked up yet, or this panel has no session.
    Unknown,
    Auto,
    Choose,
    SwitchedOff,
    NoBridge,
}

/// A verdict's word as a card says it.
pub fn duck_verdict_word(verdict: &str) -> &'static str {
    match verdict {
        "accepted" => "accepted",
        "already_done" => "already done",
        "not_relevant" => "not relevant",
        "needs_evidence" => "needs evidence",
        _ => "answered",
    }
}
