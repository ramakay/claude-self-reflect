use super::*;

fn sample_row(room: &str, term: u64, session: &str, provider: Provider, at: f64) -> LeadTermRow {
    LeadTermRow {
        room: room.to_string(),
        term,
        session: session.to_string(),
        provider,
        model: Some("claude-opus-5-5".to_string()),
        effort: Some("high".to_string()),
        mode: Mode::Interactive,
        seat_lane: None,
        how: "election".to_string(),
        reason: "weekly quota 80.0% to 40.0%".to_string(),
        scores: Some("[]".to_string()),
        at,
        gap_secs: None,
        handoff_tokens: None,
        handoff_cache_read_tokens: None,
        runs_finished: 0,
        accept_secs: Vec::new(),
    }
}
