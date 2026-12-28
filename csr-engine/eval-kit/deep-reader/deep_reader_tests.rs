use super::*;

fn passage<'a>(
    id: &'a str,
    text: &'a str,
    session: usize,
    positions: &'a [i64],
    eligible: bool,
) -> Passage<'a> {
    Passage {
        id,
        text,
        session,
        positions,
        eligible,
    }
}

#[test]
fn response_validation_distinguishes_empty_from_malformed() {
    assert_eq!(parse_indices("[]", 4), Some(vec![]));
    assert_eq!(parse_indices(" [3, 0] ", 4), Some(vec![3, 0]));
    assert_eq!(parse_indices("```json\n[2,1]\n```", 4), Some(vec![2, 1]));
    for bad in [
        "null",
        "{}",
        "[true]",
        "[1.0]",
        "[1e0]",
        "[-1]",
        "[4]",
        "[1,1]",
        "[0,1,2,3,4,5]",
        "[\"1\"]",
        "[1] extra",
    ] {
        assert_eq!(parse_indices(bad, 4), None, "{bad}");
    }
    assert_eq!(
        parse_indices(&format!("{}[]", " ".repeat(MAX_RESPONSE_BYTES)), 4),
        None
    );
}

#[test]
fn first_guard_and_lazily_normalized_ranked_supplements() {
    let rows = [
        passage("p0", "a special guard phrase present today", 0, &[0], false),
        passage("p1", "second primary text record details", 1, &[0], false),
        passage("p2", "third primary text record details", 2, &[0], false),
        passage("p3", "fourth primary text record details", 3, &[0], false),
        passage("p4", "fifth primary text record details", 4, &[0], false),
        passage("deny", "unauthorized supplementary passage", 0, &[0], false),
        passage("lex", "Lexical first candidate details", 5, &[0], true),
        passage("dup", "LEXICAL first, candidate DETAILS!", 6, &[0], true),
        passage("dense", "Dense distinct candidate details", 7, &[0], true),
        passage("pool", "Backfill pool candidate details", 8, &[0], true),
        passage("short", "short", 9, &[0], true),
    ];
    let reader = DeepReader::new(&rows).unwrap();
    let page = [0, 1, 2, 3, 4];
    assert!(reader.normalized.iter().all(|entry| entry.get().is_none()));
    assert_eq!(
        reader.first("two words", &page, &[], &[], &[]).unwrap(),
        page
    );
    assert!(reader.normalized.iter().all(|entry| entry.get().is_none()));
    assert_eq!(
        reader
            .first("special guard phrase present", &page, &[6], &[6], &[8])
            .unwrap(),
        page
    );
    assert!(reader.normalized[0].get().is_some());
    assert!(reader.normalized[6].get().is_none());
    let result = reader
        .first(
            "find independent evidence now",
            &page,
            &[5, 9, 7],
            &[5, 6, 7, 10],
            &[8, 6],
        )
        .unwrap();
    assert_eq!(result, vec![0, 1, 2, 3, 4, 6, 8, 9]);
    assert_eq!(
        reader.choose(&result, &[7, 5, 1]).unwrap(),
        vec![9, 6, 1, 0, 2]
    );
    assert_eq!(reader.choose(&result, &[5, 5]).unwrap(), page);
    assert_eq!(reader.choose(&result, &[99]).unwrap(), page);
    assert_eq!(
        reader.choose(&[0, 1, 2, 3, 4, 5], &[5]),
        Err(PlanError::UnauthorizedSupplement(5))
    );
    assert_eq!(
        reader.diverse_page(&[0, 5, 1, 2, 3, 4]).unwrap(),
        Some(page.to_vec())
    );
    assert_eq!(reader.diverse_page(&[0, 5, 1]).unwrap(), None);
    assert_eq!(
        reader.first("find independent evidence now", &page, &[], &[99], &[]),
        Err(PlanError::UnknownHandle(99))
    );
}

#[test]
fn second_preserves_nearest_and_rrf_ties_and_excludes_prior() {
    let rows = [
        passage("p0", "primary passage zero details", 0, &[0], false),
        passage("p1", "primary passage one details", 1, &[10], false),
        passage("p2", "primary passage two details", 2, &[20], false),
        passage("p3", "primary passage three details", 3, &[30], false),
        passage("p4", "primary passage four details", 4, &[40], false),
        passage(
            "prior",
            "earlier unchosen supplemental detail",
            0,
            &[1],
            true,
        ),
        passage("n6", "nearby candidate six details", 0, &[8], true),
        passage("n7", "nearby candidate seven details", 0, &[8], true),
        passage("n8", "nearby candidate eight details", 1, &[14], true),
        passage("n9", "session tail nine details", 2, &[100], true),
        passage("b10", "broader candidate ten details", 10, &[1], true),
        passage("b11", "broader candidate eleven details", 11, &[1], true),
    ];
    let reader = DeepReader::new(&rows).unwrap();
    let prior = [0, 1, 2, 3, 4, 5];
    let lexical = [vec![5, 6, 7, 8, 11, 10]];
    let mean = [7, 6, 8, 9, 10, 11, 5];
    let menu = reader.second(&prior, &[], &lexical, &[], &mean).unwrap();
    assert_eq!(menu, vec![0, 1, 2, 3, 4, 8, 7, 6, 9, 11, 10]);
    assert_eq!(
        reader.second(&prior[..5], &[], &[], &[], &[]).unwrap(),
        prior[..5]
    );
    assert_eq!(
        reader.second(&prior, &[], &lexical, &[], &mean[..6]),
        Err(PlanError::IncompleteSemanticRank)
    );
}

#[test]
fn normalization_handles_unicode_character_length_and_unique_ids() {
    assert_eq!(normalize("ÉCOLE, ç_2; a\u{301} 中 ½"), "école ç_2 a 中 ½");
    let rows = [
        passage("same", "first", 0, &[], false),
        passage("same", "second", 1, &[], true),
    ];
    assert!(matches!(
        DeepReader::new(&rows),
        Err(PlanError::DuplicateId)
    ));
}
