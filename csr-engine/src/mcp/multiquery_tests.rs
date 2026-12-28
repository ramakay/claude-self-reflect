use super::*;
use crate::mcp::CsrServer;
use serde_json::json;

#[test]
fn multiquery_schemas_preserve_query_only_and_advertise_hints() {
    let old = json!({"query": "  what did we call it?  "});
    let reflect: ReflectOnPastParams = serde_json::from_value(old.clone()).unwrap();
    let quick: QuickCheckParams = serde_json::from_value(old).unwrap();
    assert_eq!(reflect.query, "  what did we call it?  ");
    assert_eq!(quick.query, reflect.query);
    assert!(reflect.alternates.is_none() && reflect.exact.is_none() && reflect.when.is_none());
    assert!(reflect.passage_offset.is_none());
    assert!(reflect.include_evidence.is_none());
    assert!(quick.alternates.is_none() && quick.exact.is_none() && quick.when.is_none());

    for name in ["csr_reflect_on_past", "csr_quick_check"] {
        let tool = CsrServer::find_tool(name).unwrap();
        let schema = &tool.input_schema;
        assert_eq!(schema["required"], json!(["query"]));
        for field in ["alternates", "exact", "when"] {
            assert!(schema["properties"].get(field).is_some());
        }
        assert!(tool.description.as_deref().unwrap().contains("verbatim"));
        assert_eq!(
            schema["properties"].get("passage_offset").is_some(),
            name == "csr_reflect_on_past"
        );
        assert_eq!(
            schema["properties"].get("include_evidence").is_some(),
            name == "csr_reflect_on_past"
        );
    }
}

#[test]
fn multiquery_trims_deduplicates_and_bounds_optional_inputs() {
    let hints = Hints::new(
        "  Original question  ",
        Some(vec![
            "  ".into(),
            "ORIGINAL   question".into(),
            "  First  ".into(),
            "first".into(),
            "x".repeat(MAX_PHRASE_BYTES + 1),
            "second".into(),
            "third".into(),
            "fourth".into(),
        ]),
        Some(
            [" Third ", "ID-A", "ID-B", "ID-C", "ID-D", "ID-E", "ID-F"]
                .map(str::to_owned)
                .into(),
        ),
        Some("  2026-12-01  "),
    );
    assert_eq!(
        hints.phrases,
        ["First", "second", "third", "ID-A", "ID-B", "ID-C", "ID-D"]
    );
    assert_eq!(hints.exact, ["Third", "ID-A", "ID-B", "ID-C", "ID-D"]);
    assert!(hints.matches_when("2026-12-01T15:00:00Z"));
    assert!(!hints.matches_when("2026-11-01T15:00:00Z"));
    assert!(!hints.matches_when("unknown"));
    assert!(Hints::new("a", Some(vec![" A ".into()]), None, Some("nonsense")).is_empty());
}

#[test]
fn multiquery_interleaves_first_occurrences_and_advises_on_weak_results() {
    let lists = vec![vec!["a", "b", "c"], vec!["d", "a"], vec!["b", "e"]];
    assert_eq!(interleave(lists, |row| row), ["a", "d", "b", "e", "c"]);
    let weak = "<quick_search>\n  <relevance>weak</relevance>\n</quick_search>\n".to_owned();
    assert!(Hints::default()
        .advise(weak.clone())
        .contains("<recall_hint>Supply exact"));
    let hints = Hints::new("original", Some(vec!["alt".into()]), None, None);
    assert!(hints.advise(weak).contains("<recall_hint>Supply exact"));
}

#[test]
fn a_time_that_cannot_be_read_is_said_once_on_the_page() {
    let page = "<search>\n  <meta>\n  </meta>\n</search>\n";
    let quick = "<quick_search>\n  <found>true</found>\n</quick_search>\n";
    let endless = "x".repeat(200);
    let told = |when, page: &str| Hints::new("q", None, None, when).advise(page.to_owned());
    for page in [page, quick] {
        for unread in ["around the big outage", "2026-13-45", endless.as_str()] {
            let answer = told(Some(unread), page);
            assert_eq!(answer.matches(WHEN_UNREAD).count(), 1, "{answer}");
            assert!(answer.contains("</search_note>\n</"), "{answer}");
        }
        for when in [None, Some(" "), Some("last week"), Some("2026-12-01")] {
            assert!(!told(when, page).contains("search_note"));
        }
    }
    let hints = Hints::new("q", None, None, Some("whenever"));
    hints.daemon_note.set("The daemon is busy.").unwrap();
    let both = hints.advise(page.to_owned());
    assert_eq!(both.matches("<search_note>").count(), 1, "{both}");
    assert!(both.contains("The daemon is busy. The time in when"));
}

#[test]
fn passage_pagination_validates_clean_hints_and_page_window() {
    let make = || Hints::new("original", Some(vec!["alt".into()]), None, None);
    assert_eq!(
        make().with_passage_offset(None, 5).unwrap().passage_offset,
        None
    );
    assert_eq!(
        make()
            .with_passage_offset(Some(0), 5)
            .unwrap()
            .passage_offset,
        Some(0)
    );
    assert_eq!(
        make()
            .with_passage_offset(Some(5), 5)
            .unwrap()
            .passage_offset,
        Some(5)
    );
    assert!(make().with_passage_offset(Some(usize::MAX), 5).is_err());
    assert!(make().with_passage_offset(Some(0), usize::MAX).is_err());
    assert!(make().with_passage_offset(Some(0), 0).is_err());
    let dropped = Hints::new(
        "original",
        Some(vec![" ".into(), " ORIGINAL ".into()]),
        None,
        Some("2026-12-01"),
    );
    assert!(dropped.with_passage_offset(Some(0), 5).is_err());
    let exact_only = Hints::new("original", None, Some(vec!["ID-1".into()]), None);
    assert!(exact_only.with_passage_offset(Some(0), 5).is_ok());
}

#[test]
fn inline_evidence_requires_usable_hints_and_excludes_passage_pagination() {
    let hints = Hints::new("original", Some(vec!["alternate".into()]), None, None);
    assert!(
        hints
            .clone()
            .with_inline_evidence(true)
            .unwrap()
            .include_evidence
    );
    assert!(
        !hints
            .clone()
            .with_inline_evidence(false)
            .unwrap()
            .include_evidence
    );
    assert!(hints
        .with_passage_offset(Some(0), 5)
        .unwrap()
        .with_inline_evidence(true)
        .is_err());
    assert!(Hints::default().with_inline_evidence(true).is_err());
    let exact = Hints::new("original", None, Some(vec!["literal".into()]), None);
    assert!(exact.with_inline_evidence(true).is_ok());
}
