//! Plain-English descriptions for Neon reader denial and error outcomes.
//! CSR's own 180s pacing and meter/scrubber rules never claim Google rate-limited the user.

fn is_vendor_rate_limit(raw: &str) -> bool {
    raw.contains("429") || raw.contains("RESOURCE_EXHAUSTED")
}

fn pacing_countdown(read_at: Option<f64>, now: f64) -> String {
    let Some(at) = read_at else {
        return "Neon reads every 3 min".into();
    };
    let rem = (180.0 - (now - at)).max(0.0);
    if rem >= 60.0 {
        format!(
            "Neon reads every 3 min · next in {}m",
            (rem / 60.0).ceil() as u64
        )
    } else if rem > 0.0 {
        "Neon reads every 3 min · next in <1m".into()
    } else {
        "Neon reads every 3 min".into()
    }
}

/// Heading status suffix next to "powered by Neon".
pub(crate) fn heading_status(neon: bool, split: bool, outcome: Option<&str>) -> String {
    let prefix = if neon && split {
        " · dreams Claude"
    } else {
        ""
    };
    let Some(outcome) = outcome else {
        return prefix.to_owned();
    };
    let suffix = if is_vendor_rate_limit(outcome) {
        " · Google rate limited".to_owned()
    } else if let Some(why) = outcome.strip_prefix("neon-denied:") {
        match why {
            "rate limit" => " · reads every 3 min".to_owned(),
            "stale meter" => " · Gemini meter stale".to_owned(),
            "unknown meter" => " · Gemini meter unavailable".to_owned(),
            "Gemini ≥80% used" => " · Gemini ≥80% used".to_owned(),
            "scrubber off" => " · scrubber off".to_owned(),
            "reader busy" => " · reading another session".to_owned(),
            "reader switched off" => " · reader off".to_owned(),
            "look expired" => " · read skipped".to_owned(),
            "note already open" => " · note open".to_owned(),
            other => format!(" · {other}"),
        }
    } else if let Some(why) = outcome.strip_prefix("neon-error:") {
        format!(" · {why}")
    } else {
        return prefix.to_owned();
    };
    if neon {
        format!("{prefix}{suffix}")
    } else {
        format!(" · Neon{}", suffix)
    }
}

/// Bridge node status line for a Neon denial or error outcome.
pub(crate) fn node_state(outcome: &str, read_at: Option<f64>, now: f64) -> Option<String> {
    if is_vendor_rate_limit(outcome) {
        return Some("Google rate limited".into());
    }
    if let Some(why) = outcome.strip_prefix("neon-denied:") {
        return Some(match why {
            "rate limit" => pacing_countdown(read_at, now),
            "stale meter" => "CSR paused · Gemini meter stale".into(),
            "unknown meter" => "CSR paused · Gemini meter unavailable".into(),
            "Gemini ≥80% used" => "CSR paused · Gemini ≥80% used".into(),
            "scrubber off" => "CSR paused · scrubber off".into(),
            "reader busy" => "Neon reading another session".into(),
            "reader switched off" => "Neon reader switched off".into(),
            "look expired" => "CSR skipped read · session moved on".into(),
            "note already open" => "CSR paused · note open".into(),
            other => format!("CSR paused · {other}"),
        });
    }
    outcome
        .strip_prefix("neon-error:")
        .map(|why| format!("Neon error: {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_csr_denial_uses_honest_words_and_never_blames_google_or_rate_limit() {
        let now = 10_000.0;
        let reasons = [
            (
                "neon-denied:rate limit",
                "Neon reads every 3 min · next in 2m",
                "reads every 3 min",
            ),
            (
                "neon-denied:stale meter",
                "CSR paused · Gemini meter stale",
                "Gemini meter stale",
            ),
            (
                "neon-denied:unknown meter",
                "CSR paused · Gemini meter unavailable",
                "Gemini meter unavailable",
            ),
            (
                "neon-denied:Gemini ≥80% used",
                "CSR paused · Gemini ≥80% used",
                "Gemini ≥80% used",
            ),
            (
                "neon-denied:scrubber off",
                "CSR paused · scrubber off",
                "scrubber off",
            ),
            (
                "neon-denied:reader busy",
                "Neon reading another session",
                "reading another session",
            ),
            (
                "neon-denied:reader switched off",
                "Neon reader switched off",
                "reader off",
            ),
            (
                "neon-denied:look expired",
                "CSR skipped read · session moved on",
                "read skipped",
            ),
            (
                "neon-denied:note already open",
                "CSR paused · note open",
                "note open",
            ),
        ];
        for (outcome, expected_node, expected_head) in reasons {
            let node = node_state(outcome, Some(now - 60.0), now).unwrap();
            assert_eq!(node, expected_node, "{outcome}");
            assert!(!node.to_lowercase().contains("rate limit"), "{node}");
            assert!(!node.to_lowercase().contains("google limit"), "{node}");

            let head = heading_status(true, false, Some(outcome));
            assert!(head.contains(expected_head), "{outcome}: {head}");
            assert!(!head.to_lowercase().contains("rate limit"), "{head}");
            assert!(!head.to_lowercase().contains("google limit"), "{head}");
        }

        // Only actual vendor 429 / RESOURCE_EXHAUSTED mentions Google rate limit.
        for vendor in ["neon-error:429", "neon-error:RESOURCE_EXHAUSTED"] {
            let node = node_state(vendor, Some(now - 60.0), now).unwrap();
            assert_eq!(node, "Google rate limited", "{vendor}");
            let head = heading_status(true, false, Some(vendor));
            assert_eq!(head, " · Google rate limited", "{vendor}");
        }
    }
}
