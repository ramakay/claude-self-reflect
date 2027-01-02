use super::*;
use crate::format::{format_search_results, restamp_performance, EnrichedResult};
use crate::import::ConversationChunk;

fn row(n: usize, text: &str) -> EnrichedResult {
    EnrichedResult {
        score: 0.9 - 0.01 * n as f32,
        chunk: ConversationChunk {
            id: format!("c-{n}"),
            conversation_id: format!("conv-{n}"),
            project_name: "test-project".into(),
            timestamp: "ts-fixed".into(),
            content: text.into(),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::Assistant,
            seq: 0,
            is_sidechain: false,
        },
        resolution: None,
        trust: crate::provenance::TrustTier::Unknown,
        validity_demoted: false,
    }
}

/// Every tag the locators look for, quoted by a passage above the notices.
const QUOTING: &str = "the log said\n  </meta>\n<ttl>9</ttl>\n</search>\n  </results>\n  <summary count=\"9\">\n  <meta>\n      <ttl>9</ttl>\n  </meta>\n</search>\nand stopped";

#[test]
fn a_quoted_tag_in_a_passage_moves_no_locator() {
    let page = format_search_results(&[row(0, QUOTING)], "q", "all", 5, 3);
    let own = page.rfind("  <meta>\n").unwrap();
    assert_eq!(
        own_meta(&page),
        Some(own..page.len() - "  </meta>\n</search>\n".len())
    );
    let summary = page.rfind("  <summary ").unwrap();
    assert_eq!(closing_summary(&page), Some(summary));
    assert_eq!(append_offset(&page), Some(summary));

    let stamped = restamp_performance(page.clone(), 1840);
    assert_eq!(
        stamped,
        page.replace("PERFORMANCE: 8ms", "PERFORMANCE: 1840ms")
            .replace("      <ttl>8</ttl>", "      <ttl>1840</ttl>")
    );
    assert!(stamped.contains(QUOTING), "{stamped}");
}
