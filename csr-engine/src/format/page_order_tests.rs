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

#[test]
fn the_first_passage_opens_the_page() {
    let long = "A long first passage about the walnut door. ".repeat(20);
    let rows: Vec<_> = (0..5).map(|n| row(n, &long)).collect();
    let query = "why does the walnut door jam in january ".repeat(8);
    let page = format_search_results(&rows, &query, "all", 5, 3);
    let first = page[..page.find("<excerpt>").unwrap()].chars().count();
    assert!(first < 350, "first excerpt at {first}: {page}");
    let at = |mark: &str| page.find(mark).unwrap();
    assert!(at("  </results>\n") < at("  <summary "));
    assert!(page.ends_with("  </meta>\n</search>\n"));
}

#[test]
fn a_page_without_results_keeps_its_bytes() {
    let page = format_search_results(&[], "q", "all", 1, 1);
    assert_eq!(
        page,
        "\u{274c} NO RESULTS: No conversations found matching 'q'\n\n<search>\n  <meta>\n    <q>q</q>\n    <scope>all</scope>\n    <count>0</count>\n    <perf>\n      <ttl>2</ttl>\n      <emb>1</emb>\n      <srch>1</srch>\n      <cols>1</cols>\n    </perf>\n  </meta>\n  <results>\n  </results>\n</search>\n"
    );
    assert_eq!(append_offset(&page), Some(page.len() - CLOSE.len()));
    assert!(page[own_meta(&page).unwrap()].contains("<count>0</count>"));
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

#[test]
fn a_header_first_page_is_read_from_the_top() {
    let old = format!(
        "<search>\n  <summary count=\"1\">\n  </summary>\n  <meta>\n    <q>q</q>\n  </meta>\n  <results>\n    <r rank=\"1\"><excerpt><![CDATA[{QUOTING}]]></excerpt></r>\n  </results>\n</search>\n"
    );
    let meta = old.find("  <meta>\n").unwrap();
    let close = meta + old[meta..].find("  </meta>\n").unwrap();
    assert_eq!(own_meta(&old), Some(meta..close));
    assert_eq!(closing_summary(&old), None);
    assert_eq!(append_offset(&old), Some(old.len() - CLOSE.len()));
    assert_eq!(append_offset("no page"), None);
    assert_eq!(own_meta("no page"), None);
}

#[test]
fn moving_the_notices_changes_no_block() {
    let mut page = String::from("open\nNOTICES\nrows\nnotes\n");
    let head = page.find("NOTICES").unwrap()..page.find("rows").unwrap();
    notices_last(&mut page, head);
    assert_eq!(page, "open\nrows\nnotes\nNOTICES\n");
}
