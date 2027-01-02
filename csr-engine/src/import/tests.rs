use super::*;

const YSK_FORWARD: &str = "Here is a note offered by a side agent:\n\n> **Retry storm fixed**\n>\n> Heads up \u{b7} the importer retry loop was capped [commit f154ead].\n> It no longer re-queues failed chunks.";

use crate::provenance::Speaker;

fn write_rows(dir: &Path, name: &str, rows: &[serde_json::Value]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(
        &path,
        rows.iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    path
}

#[path = "tests/harness_rows_tests.rs"]
mod harness_rows_tests;

#[path = "tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "tests/tool_csr_tests.rs"]
mod tool_csr_tests;
