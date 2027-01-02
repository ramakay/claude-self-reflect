use super::*;

fn import_dsts(frag: &GraphFragment) -> Vec<&str> {
    frag.edges
        .iter()
        .filter(|e| e.kind == "imports")
        .map(|e| e.dst_id.as_str())
        .collect()
}

#[test]
fn python_from_import_and_aliased_import() {
    // Spec fixture. `join` is extracted correctly but is also in the frozen
    // NOISE_CALLEES set (string ops), so edge emission filters it — same
    // is_noise_callee gate as calls. Assert raw symbols + non-noise edges.
    let src = "from os.path import join, exists\nimport numpy as np\n";
    let grep = SupportLang::Python.ast_grep(src);
    let root = grep.root();
    let mut raw: Vec<(String, String)> = Vec::new();
    for kind in import_kinds(SupportLang::Python) {
        let matcher = KindMatcher::new(kind, SupportLang::Python);
        for n in root.find_all(&matcher) {
            raw.extend(import_symbols(&n, SupportLang::Python));
        }
    }
    assert!(
        raw.iter().any(|(s, m)| s == "join" && m == "os.path"),
        "AST extraction must yield join from os.path: {raw:?}"
    );
    assert!(
        raw.iter().any(|(s, m)| s == "exists" && m == "os.path"),
        "AST extraction must yield exists from os.path: {raw:?}"
    );
    assert!(
        raw.iter().any(|(s, m)| s == "np" && m == "numpy"),
        "AST extraction must yield np from numpy: {raw:?}"
    );
    assert!(
        is_noise_callee("join"),
        "fixture assumes join is noise-filtered at edge emission"
    );

    let frag = extract_graph_fragment(
        src,
        SupportLang::Python,
        "a.py",
        "repo",
        "proj",
        "conv_1",
        "sess_1",
    );
    let dsts = import_dsts(&frag);
    assert!(
        !dsts.contains(&"name:join"),
        "join is NOISE_CALLEES — must not emit import edge: {dsts:?}"
    );
    assert!(
        dsts.contains(&"name:exists"),
        "expected name:exists among {dsts:?}"
    );
    assert!(dsts.contains(&"name:np"), "expected name:np among {dsts:?}");
}
