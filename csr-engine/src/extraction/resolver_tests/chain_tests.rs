use super::*;

#[test]
fn a_planned_resolve_replayed_equals_the_direct_resolve() {
    let direct = mem();
    let planned = mem();
    mixed_graph(&direct);
    mixed_graph(&planned);
    let exists = |f: &str| f != "gone.rs";

    let want = resolve_edges(&direct, "proj", &exists).unwrap();
    let before = edge_dump(&planned);
    let (got, writes) = plan_resolve(&planned, "proj", &exists).unwrap();
    assert_eq!(edge_dump(&planned), before, "planning writes nothing");
    assert!(!writes.is_empty());
    assert_eq!(apply_planned(&planned, &writes).unwrap(), 0);

    assert_eq!(edge_dump(&planned), edge_dump(&direct));
    assert_eq!(got.resolved, want.resolved);
    assert_eq!(got.stale, want.stale);
    assert_eq!(got.ambiguous_remaining, want.ambiguous_remaining);
    // The fixture reaches the verdicts the test is about.
    let dump = edge_dump(&direct);
    let find = |src: &str, dst: &str| {
        dump.iter()
            .find(|e| e.0 == src && e.1.ends_with(dst))
            .cloned()
            .unwrap()
    };
    assert_eq!(find("foo", "bar").3, 1);
    assert_eq!(find("foo", "baz").3, 1);
    assert_eq!(find("caller", "dup_x").3, 1, "co-edit breaks the tie");
    assert_eq!(find("caller", "twin_x").3, 1, "co-edit breaks the tie");
    assert_eq!(find("ghost", "name:mystery").5, "file_missing");
}
