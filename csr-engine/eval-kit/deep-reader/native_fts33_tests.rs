use super::*;

fn fixture() -> NativeFts {
    NativeFts::new([
        (0, "alpha alpha alpha beta", true),
        (2, "alpha beta", true),
        (5, "alpha beta", true),
        (7, "beta gamma gamma gamma", true),
        (9, "alpha gamma", true),
        (13, "alpha beta excluded", false),
    ])
    .unwrap()
}

#[test]
fn terms_follow_python_unicode_lowercase_and_sort() {
    assert_eq!(
        query_terms("café_Ångström ² Ⅲ ١٢ İ x-y Σ ΟΣ"),
        "\"café\" OR \"i\" OR \"x\" OR \"y\" OR \"²\" OR \"ångström\" OR \"ος\" OR \"σ\" OR \"١٢\" OR \"ⅲ\""
    );
    assert_eq!(
        query_terms("ALPHA alpha_beta -- !!"),
        "\"alpha\" OR \"beta\""
    );
    assert_eq!(
        query_terms("AND OR SELECT * \" ^ - :"),
        "\"and\" OR \"or\" OR \"select\""
    );
    assert!(query_terms("_--!?\"' ").is_empty());
}

#[test]
fn matches_python_bm25_rank_ties_and_original_indices() {
    let index = fixture();
    // These lists come from Python sqlite3's identical FTS5 fixture and SQL.
    assert_eq!(index.rank("alpha", 20).unwrap(), vec![0, 2, 5, 9]);
    assert_eq!(index.rank("alpha GAmma", 20).unwrap(), vec![7, 9, 0, 2, 5]);
    assert_eq!(index.rank("beta", 80).unwrap(), vec![2, 5, 0, 7]);
    assert_eq!(index.rank("alpha_beta", 80).unwrap(), vec![0, 2, 5, 9, 7]);
    assert_eq!(index.rank("alpha alpha alpha", 2).unwrap(), vec![0, 2]);
    assert_eq!(
        index
            .rank_queries(&["beta", "alpha", "---", "excluded"])
            .unwrap(),
        vec![vec![2, 5, 0, 7], vec![0, 2, 5, 9], vec![], vec![]]
    );
    assert_eq!(index.rank("alpha", 20).unwrap(), vec![0, 2, 5, 9]);
}

#[test]
fn filtering_precedes_storage_and_ranking() {
    let index = fixture();
    let count: i64 = index
        .connection
        .query_row("SELECT count(*) FROM msgs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 5);
    assert!(index.rank("excluded", 80).unwrap().is_empty());
    let empty = NativeFts::new([(0, "hidden", false)]).unwrap();
    assert!(empty.rank("hidden", 80).unwrap().is_empty());
}

#[test]
fn bounds_and_corpus_order_are_checked() {
    let index = NativeFts::new((0..100).map(|i| (2 * i, "repeat", true))).unwrap();
    assert_eq!(
        index.rank("repeat", 80).unwrap(),
        (0..80).map(|i| 2 * i).collect::<Vec<_>>()
    );
    assert!(index.rank("repeat", 0).unwrap().is_empty());
    assert!(index.rank("repeat", 81).is_err());
    assert!(index.rank_queries(&["repeat"; 5]).is_err());
    assert!(NativeFts::new([(1, "first", true), (1, "duplicate", true)]).is_err());
    assert!(NativeFts::new([(2, "first", true), (1, "out-of-order", false)]).is_err());
}
