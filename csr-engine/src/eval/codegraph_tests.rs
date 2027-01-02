use std::sync::Arc;

use super::*;
use crate::storage::Storage;

fn seed_backfill_node(shadow: &Arc<Storage>, id: &str, file: &str, name: &str) {
    shadow
        .upsert_code_node(&NodeRow {
            id: id.into(),
            repo: "repo".into(),
            project: "proj".into(),
            file: file.into(),
            lang: "rust".into(),
            kind: "function".into(),
            name: name.into(),
            first_conv_id: "c".into(),
            last_conv_id: "c".into(),
            ..NodeRow::default()
        })
        .unwrap();
}

#[path = "codegraph_tests/backfill_tests.rs"]
mod backfill_tests;

#[path = "codegraph_tests/backfill_repoints_tests.rs"]
mod backfill_repoints_tests;
