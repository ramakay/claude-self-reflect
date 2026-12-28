//! Experimental replacement for the content LIKE expressions in the eval scan.
//! The row query and batching stay the same. Unsupported patterns, unusual
//! content storage classes, and non-default LIKE behavior use the SQL path.

use std::collections::HashMap;

use memchr::{memchr, memmem};
use regex::Regex;
use rusqlite::{types::ValueRef, Connection};

use super::EvalScanRow;

type ScanRows = HashMap<String, Vec<EvalScanRow>>;

/// [`super::conversation_eval_scan`] for several conversations in one query per 200
/// ids: the rows of each conversation, keyed by conversation id. A
/// conversation with no chunk is absent from the map.
pub fn conversation_eval_scan_many(
    conn: &Connection,
    conversation_ids: &[String],
    like_patterns: &[&str],
    output_patterns: &[&str],
) -> anyhow::Result<ScanRows> {
    if conversation_ids.len() >= 6 {
        if let Some(rows) = try_many(conn, conversation_ids, like_patterns, output_patterns) {
            return rows;
        }
    }
    let any_of = |first: usize, count: usize| {
        if count == 0 {
            "0".to_string()
        } else {
            (first..first + count)
                .map(|i| format!("c.content LIKE ?{i}"))
                .collect::<Vec<_>>()
                .join(" OR ")
        }
    };
    let marked = any_of(1, like_patterns.len());
    let output_marked = any_of(1 + like_patterns.len(), output_patterns.len());
    let first_id = 1 + like_patterns.len() + output_patterns.len();
    let mut found: HashMap<String, Vec<EvalScanRow>> = HashMap::new();
    for batch in conversation_ids.chunks(200) {
        let marks = (first_id..first_id + batch.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT c.conversation_id, c.id, c.seq, p.author, ({marked}), ({output_marked}),
                    CASE WHEN p.author = 'assistant'
                          AND (c.content LIKE '%[Bash:%'
                               OR c.content LIKE '%external_agent_tool_call: Bash%')
                         THEN c.content END,
                    p.source_conv_id
             FROM chunks c LEFT JOIN chunk_provenance p ON p.chunk_id = c.id
             WHERE c.conversation_id IN ({marks})"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut args: Vec<&dyn rusqlite::ToSql> = Vec::new();
        args.extend(like_patterns.iter().map(|p| p as &dyn rusqlite::ToSql));
        args.extend(output_patterns.iter().map(|p| p as &dyn rusqlite::ToSql));
        args.extend(batch.iter().map(|id| id as &dyn rusqlite::ToSql));
        let rows = stmt.query_map(args.as_slice(), |row| {
            Ok((
                row.get::<_, String>(0)?,
                EvalScanRow {
                    id: row.get(1)?,
                    seq: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    author: row.get(3)?,
                    marked: row.get::<_, i64>(4)? != 0,
                    output_marked: row.get::<_, i64>(5)? != 0,
                    bash_text: row.get(6)?,
                    source_conv: row.get(7)?,
                },
            ))
        })?;
        for row in rows {
            let (conversation, scan) = row?;
            found.entry(conversation).or_default().push(scan);
        }
    }
    Ok(found)
}

/// Accept the current unanchored SQL patterns. A cheap literal search handles
/// ordinary patterns and rejects almost all rows for patterns with underscores.
/// On the remaining rows the regex implements the one-scalar LIKE wildcard.
struct Pattern {
    anchor: memmem::Finder<'static>,
    wildcard: Option<Regex>,
}

impl Pattern {
    fn new(pattern: &str) -> Option<Self> {
        let body = pattern.strip_prefix('%')?.strip_suffix('%')?;
        if body.is_empty() || body.contains('%') || body.contains('\0') || body.len() > 512 {
            return None;
        }

        // SQLite's default LIKE only folds ASCII A-Z; retaining all other
        // UTF-8 bytes also preserves literal non-ASCII case distinctions.
        let folded = body.to_ascii_lowercase();
        let anchor = folded.split('_').max_by_key(|part| part.len())?;
        if anchor.is_empty() {
            return None;
        }
        let anchor = memmem::Finder::new(anchor.as_bytes()).into_owned();

        let wildcard = if folded.contains('_') {
            let mut expression = String::from("(?s)");
            for (index, part) in folded.split('_').enumerate() {
                if index > 0 {
                    expression.push('.');
                }
                expression.push_str(&regex::escape(part));
            }
            Some(Regex::new(&expression).ok()?)
        } else {
            None
        };

        Some(Self { anchor, wildcard })
    }

    fn matches(&self, folded: &str) -> bool {
        self.anchor.find(folded.as_bytes()).is_some()
            && self
                .wildcard
                .as_ref()
                .is_none_or(|pattern| pattern.is_match(folded))
    }
}

fn patterns(input: &[&str]) -> Option<Vec<Pattern>> {
    input.iter().map(|pattern| Pattern::new(pattern)).collect()
}

fn any_match(patterns: &[Pattern], folded: &str) -> bool {
    patterns.iter().any(|pattern| pattern.matches(folded))
}

/// Fast path for the fixed eval marker, output marker, and Bash LIKE patterns.
/// None signals the caller to use its existing SQL implementation. SQL errors
/// in the row query itself are returned normally.
pub(super) fn try_many(
    conn: &Connection,
    conversation_ids: &[String],
    like_patterns: &[&str],
    output_patterns: &[&str],
) -> Option<anyhow::Result<ScanRows>> {
    let marks = patterns(like_patterns)?;
    let outputs = patterns(output_patterns)?;
    let bash = patterns(&["%[Bash:%", "%external_agent_tool_call: Bash%"])?;

    // A caller can change LIKE's case behavior on a connection. Avoid relying
    // on that connection matching the engine's normal SQLite configuration.
    let default_like = conn
        .query_row(
            "SELECT ('A' LIKE 'a')
                 AND NOT ('É' LIKE 'é')
                 AND (('a' || char(10) || 'b') LIKE 'a_b')
                 AND (('a' || char(0) || 'b') LIKE 'a')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if !default_like {
        return None;
    }

    match scan(conn, conversation_ids, &marks, &outputs, &bash) {
        Ok(Some(rows)) => Some(Ok(rows)),
        Ok(None) => None,
        Err(error) => Some(Err(error)),
    }
}

fn scan(
    conn: &Connection,
    conversation_ids: &[String],
    marks: &[Pattern],
    outputs: &[Pattern],
    bash: &[Pattern],
) -> anyhow::Result<Option<ScanRows>> {
    let mut found = ScanRows::new();
    // Reuse a buffer across all rows. Only Bash matches need an owned copy of
    // the original, unfolded content.
    let mut folded = String::new();

    for batch in conversation_ids.chunks(200) {
        let placeholders = (1..=batch.len())
            .map(|index| format!("?{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT c.conversation_id, c.id, c.seq, p.author, c.content,
                    p.source_conv_id, (p.author = 'assistant')
             FROM chunks c LEFT JOIN chunk_provenance p ON p.chunk_id = c.id
             WHERE c.conversation_id IN ({placeholders})"
        );
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(batch.iter()))?;

        while let Some(row) = rows.next()? {
            let ValueRef::Text(content) = row.get_ref(4)? else {
                // SQLite LIKE's dynamic-type coercion and BLOB handling are
                // deliberately left to the original SQL path.
                return Ok(None);
            };
            let Ok(original) = std::str::from_utf8(content) else {
                // SQLite may accept malformed UTF-8 in LIKE; Rust's regex
                // intentionally only sees well-formed text.
                return Ok(None);
            };

            // SQLite's LIKE terminates its input at the first NUL, but the
            // Bash CASE returns the complete value when the gate matched.
            let end = memchr(0, content).unwrap_or(content.len());
            folded.clear();
            folded.push_str(&original[..end]);
            folded.make_ascii_lowercase();

            let marked = any_match(marks, &folded);
            let output_marked = any_match(outputs, &folded);
            let assistant = row.get::<_, Option<i64>>(6)?.unwrap_or(0) != 0;
            let bash_text = (assistant && any_match(bash, &folded)).then(|| original.to_owned());
            let conversation: String = row.get(0)?;
            let scan = EvalScanRow {
                id: row.get(1)?,
                seq: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                author: row.get(3)?,
                marked,
                output_marked,
                bash_text,
                source_conv: row.get(5)?,
            };
            found.entry(conversation).or_default().push(scan);
        }
    }
    Ok(Some(found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_and_literal_match_sqlite() {
        let conn = Connection::open_in_memory().unwrap();
        let patterns = [
            "%MCP__claude%",
            "%_assistant%",
            "%a_b%",
            "%🎯 RESULTS%",
            "%É%",
            "%[Bash:%",
            "%rank1_id%",
            "%a.b*[z]%",
            "%?\\x%",
        ];
        let samples = [
            "",
            "ordinary content",
            "MCP🌱\nCLAUDE",
            "mcp__claude",
            "mcp🌱claude",
            "\nassistant",
            "\0xassistant",
            "before A\nB after",
            "a🌱b",
            "a🌱🌱b",
            "a\0b",
            "🎯 results",
            "É",
            "é",
            "[BASH:",
            "before rank1🔥id after",
            "rank1\nid",
            "a.b*[z]",
            "?\\x",
            "before\0[Bash:",
        ];
        for pattern in patterns {
            let fast = Pattern::new(pattern).unwrap();
            for sample in samples {
                let before_nul = sample.split('\0').next().unwrap().to_ascii_lowercase();
                let expected: bool = conn
                    .query_row("SELECT ?1 LIKE ?2", [sample, pattern], |row| row.get(0))
                    .unwrap();
                assert_eq!(
                    fast.matches(&before_nul),
                    expected,
                    "{pattern:?}, {sample:?}"
                );
            }
        }
    }

    #[test]
    fn rows_match_sql_and_keep_bash_content() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE chunks(
                 id TEXT PRIMARY KEY, conversation_id TEXT, seq INTEGER, content TEXT
             );
             CREATE INDEX idx_chunks_conversation ON chunks(conversation_id);
             CREATE TABLE chunk_provenance(
                 chunk_id TEXT PRIMARY KEY, author TEXT, source_conv_id TEXT
             );",
        )
        .unwrap();
        let rows = [
            ("a", "first", Some(2), "MCP🌱\nclaude"),
            ("b", "first", None, "[BASH: first\0full Bash text"),
            ("c", "first", Some(1), "marker\0[Bash: invisible"),
            (
                "d",
                "first",
                Some(3),
                "external-agent-tool-call: Bash invocation",
            ),
            ("e", "second", Some(1), "[Bash: non-assistant"),
            ("f", "second", None, "MCP__claude with no provenance"),
            ("g", "other", Some(1), "ignored"),
            ("h", "second", Some(8), "the results were É"),
        ];
        for (id, conv, seq, content) in rows {
            conn.execute(
                "INSERT INTO chunks VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, conv, seq, content],
            )
            .unwrap();
        }
        for (id, author, source) in [
            ("a", "tool_result", "origin"),
            ("b", "assistant", "origin"),
            ("c", "assistant", "first"),
            ("d", "assistant", "first"),
            ("e", "tool_result", "second"),
            ("h", "ASSISTANT", "second"),
        ] {
            conn.execute(
                "INSERT INTO chunk_provenance VALUES (?1, ?2, ?3)",
                rusqlite::params![id, author, source],
            )
            .unwrap();
        }

        let ids = vec![
            "first".to_string(),
            "second".to_string(),
            "absent".to_string(),
        ];
        let marks = ["%marker%", "%É%"];
        let outputs = ["%mcp__claude%"];
        let result = try_many(&conn, &ids, &marks, &outputs).unwrap().unwrap();
        assert!(!result.contains_key("absent"));
        assert!(!result.contains_key("other"));
        for id in ["first", "second"] {
            let expected =
                super::super::conversation_eval_scan(&conn, id, &marks, &outputs).unwrap();
            assert_eq!(format!("{:?}", result[id]), format!("{expected:?}"));
        }

        let first = &result["first"];
        let bash = first.iter().find(|row| row.id == "b").unwrap();
        assert_eq!(
            bash.bash_text.as_deref(),
            Some("[BASH: first\0full Bash text")
        );
        assert!(first
            .iter()
            .find(|row| row.id == "c")
            .unwrap()
            .bash_text
            .is_none());
        assert!(result["second"]
            .iter()
            .find(|row| row.id == "e")
            .unwrap()
            .bash_text
            .is_none());
    }

    #[test]
    fn unsupported_patterns_fall_back() {
        let conn = Connection::open_in_memory().unwrap();
        let ids = Vec::new();
        for pattern in ["abc%", "%abc", "%a%b%", "%_%", "%\0%", "%%"] {
            assert!(
                try_many(&conn, &ids, &[pattern], &[]).is_none(),
                "{pattern:?}"
            );
        }
        assert!(try_many(&conn, &ids, &[], &[]).unwrap().unwrap().is_empty());
    }
}
