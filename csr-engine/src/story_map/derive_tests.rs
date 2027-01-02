use super::*;

const NONE: (&str, &str) = ("[]", "[]");

#[allow(clippy::type_complexity)]
fn seed_evo_swap(
    storage: &Storage,
    id: &str,
    file_path: &str,
    funcs: (&str, &str),
    types: (&str, &str),
    imports: (&str, &str),
) {
    storage
        .with_connection(|c| {
            c.execute(
                "INSERT INTO code_evolution (
                        id, session_id, project_name, file_path, language, timestamp,
                        functions_added, functions_removed, types_added, types_removed,
                        imports_added, imports_removed
                    ) VALUES (?1, 'conv_1', 'csr', ?2, 'rust', ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id,
                    file_path,
                    "2026-10-14T00:00:01Z",
                    funcs.0,
                    funcs.1,
                    types.0,
                    types.1,
                    imports.0,
                    imports.1
                ],
            )?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn test_only_swaps_rank_last_and_lose_the_cap() {
    let storage = Storage::open_memory().unwrap();
    // Names starting test_, and a file under tests/, both count as test-only.
    seed_evo_swap(
        &storage,
        "evo_ff000001_1",
        "/repo/csr-engine/src/search/mod.rs",
        (r#"["test_new_drift"]"#, r#"["test_old_drift"]"#),
        NONE,
        NONE,
    );
    seed_evo_swap(
        &storage,
        "evo_ff000002_1",
        "/repo/csr-engine/tests/integration.rs",
        (r#"["extract_rank_scores"]"#, r#"["regex_lite_extract"]"#),
        NONE,
        NONE,
    );
    seed_evo_swap(
        &storage,
        "evo_ff000003_1",
        "/repo/csr-engine/src/plain.rs",
        (r#"["p1"]"#, "[]"),
        NONE,
        NONE,
    );
    let entries = derive_receipt_shifts(&storage, "conv_1");
    let swap_positions: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.claim.starts_with("Replaced "))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(entries.len(), 4);
    assert_eq!(swap_positions, vec![3], "a test-only swap is last");
    assert_eq!(
        entries[3].claim,
        "Replaced test_old_drift with test_new_drift in mod.rs"
    );

    // Four plain entries push the test-only swaps out of the cap entirely.
    for (i, f) in ["w", "x", "y", "z"].iter().enumerate() {
        seed_evo_swap(
            &storage,
            &format!("evo_ff00001{i}_1"),
            &format!("/repo/csr-engine/src/{f}.rs"),
            (r#"["a1","a2","a3","a4","a5"]"#, "[]"),
            NONE,
            NONE,
        );
    }
    let capped = derive_receipt_shifts(&storage, "conv_1");
    assert_eq!(capped.len(), 4);
    assert!(capped.iter().all(|e| !e.claim.starts_with("Replaced ")));
}
