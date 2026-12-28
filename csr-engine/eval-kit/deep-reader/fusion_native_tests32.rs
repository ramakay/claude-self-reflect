use super::*;

fn row<'a>(id: &'a str, text: &'a str, session: usize, eligible: bool) -> Passage<'a> {
    Passage {
        id,
        text,
        session,
        positions: &[],
        eligible,
    }
}

#[test]
fn fused_scores_keep_lexical_first_ties_and_respect_rank_positions() {
    let rows = [
        row(
            "p0",
            "primary record contains a guard window here",
            0,
            false,
        ),
        row("p1", "other primary evidence one", 1, false),
        row("p2", "other primary evidence two", 2, false),
        row("p3", "other primary evidence three", 3, false),
        row("p4", "other primary evidence four", 4, false),
        row("deny", "noneligible supplementary evidence", 5, false),
        row("a", "additional evidence alpha", 6, true),
        row("b", "additional evidence beta", 7, true),
        row("dup", "ADDITIONAL evidence ALPHA!", 8, true),
    ];
    let reader = DeepReader::new(&rows).unwrap();
    let page = [0, 1, 2, 3, 4];
    let query = "explain independent retrieval outcome";
    assert_eq!(
        reader
            .first_fused(query, &page, &[vec![6, 7]], &[vec![7, 6, 8]])
            .unwrap(),
        vec![0, 1, 2, 3, 4, 6, 7]
    );
    // The unauthorized entry contributes nothing but retains its source rank
    // position, exactly as the Python fusion loop does.
    assert_eq!(
        reader
            .first_fused(query, &page, &[vec![5, 6, 7]], &[vec![7, 6]])
            .unwrap(),
        vec![0, 1, 2, 3, 4, 7, 6]
    );
    assert_eq!(
        reader.first_fused(query, &page, &[vec![99]], &[]),
        Err(PlanError::UnknownHandle(99))
    );
    assert_eq!(
        reader.first_fused(query, &[0, 0, 1, 2, 3], &[], &[]),
        Err(PlanError::InvalidCandidates)
    );
    assert_eq!(
        reader
            .first_fused("a guard window here", &page, &[vec![99]], &[])
            .unwrap(),
        page
    );
    assert_eq!(
        reader
            .first_fused("two words", &page, &[], &[vec![99]])
            .unwrap(),
        page
    );
}

#[test]
fn fused_channel_and_menu_caps() {
    let ids: Vec<_> = (0..220).map(|i| format!("row{i}")).collect();
    let texts: Vec<_> = (0..220)
        .map(|i| {
            if (5..205).contains(&i) {
                "shared normalized supplementary detail".to_owned()
            } else {
                format!("distinct supplemental or primary record {i}")
            }
        })
        .collect();
    let rows: Vec<_> = ids
        .iter()
        .zip(&texts)
        .enumerate()
        .map(|(i, (id, text))| row(id, text, i, i >= 5))
        .collect();
    let reader = DeepReader::new(&rows).unwrap();
    let page = [0, 1, 2, 3, 4];
    let query = "explain independent retrieval outcome";
    let mut lexical: Vec<_> = (5..85).collect();
    lexical.push(205);
    let dense: Vec<_> = (5..220).collect();
    assert_eq!(
        reader.first_fused(query, &page, &[lexical], &[]).unwrap(),
        vec![0, 1, 2, 3, 4, 5]
    );
    assert_eq!(
        reader
            .first_fused(query, &page, &[], &[dense.clone()])
            .unwrap(),
        vec![0, 1, 2, 3, 4, 5]
    );

    let distinct_texts: Vec<_> = (0..220)
        .map(|i| format!("distinct content for record {i}"))
        .collect();
    let distinct_rows: Vec<_> = ids
        .iter()
        .zip(&distinct_texts)
        .enumerate()
        .map(|(i, (id, text))| row(id, text, i, i >= 5))
        .collect();
    let distinct = DeepReader::new(&distinct_rows).unwrap();
    assert_eq!(
        distinct.first_fused(query, &page, &[], &[dense]).unwrap(),
        (0..CANDIDATE_LIMIT).collect::<Vec<_>>()
    );
}
