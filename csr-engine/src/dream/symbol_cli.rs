//! `csr-engine symbol change`: did a commit author a change to a symbol, and
//! if it is a merge that did not, which commit did?
//!
//! The answer is computed with the receipt module's own machinery
//! ([`super::receipt::ReceiptResolver`]): the same span-level
//! [`SymbolState`](super::receipt::SymbolState), the same symbol naming as the
//! witness ledger, and the same merge rule the live dream receipt resolver
//! applies ("a merge whose first-parent diff leaves the span unchanged did not
//! author the change"). It reads git only; it never opens the database.
//!
//! `summary` is [`super::change_summary`]'s one-line "what changed" for the
//! AUTHOR commit's diff of the symbol's span (author vs its first parent), or
//! `null`: no author, a root author, a whole-file question, a symbol absent or
//! ambiguous on either side, an unreadable file, or no clean summary. A batch
//! line may carry `"summary": false` to skip it (the answer still has the key,
//! `null`).
//!
//! The command prints exactly one JSON object with stable keys:
//! `oid`, `merge`, `authored`, `author`, `author_committed_at`, `summary`.
//! Later items may ADD keys; none of these are renamed or removed. `--batch` ([`run_batch`])
//! answers many questions in one process, one JSON object per line.
//!
//! `csr-engine symbol span` ([`symbol_span`]) answers a different question:
//! where is each symbol of a file RIGHT NOW (working-tree bytes, or the blob at
//! `--at`, or bytes handed in with `--stdin`)? `{"file","lines","symbols":{"<ledger symbol>":[start,end]}}`, 1-based
//! inclusive, named exactly as the witness ledger names them. The companion uses
//! it to fire a shift note only for the symbol a tool call touches.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;

use codewitness::Auditor;
use serde_json::{json, Value};

use super::change_summary::{dialect_of, summarize};
use super::receipt::{commit_time_local, symbol_line_spans, ReceiptResolver, Subject, SymbolState};
use crate::import::backfill::{git_at, relpath_in_repo};
use crate::process::CommandDeadline;

/// One `symbol change` question.
pub struct ChangeRequest<'a> {
    /// Repository root.
    pub repo: &'a str,
    /// File, relative to `repo` (an absolute path under `repo` is accepted).
    pub file: &'a str,
    /// Ledger symbol; `None` = the whole file.
    pub symbol: Option<&'a str>,
    /// The commit asked about (any rev git resolves to a commit).
    pub oid: &'a str,
    /// The witness's `at_oid`, needed to resolve the author of a merge.
    pub from: Option<&'a str>,
    /// Compute `summary` (otherwise it is `null`).
    pub summary: bool,
}

/// Full hex oid of the commit `rev` names, or `None`.
fn resolve_commit(repo: &str, rev: &str) -> Option<String> {
    if rev.is_empty() || rev.starts_with('-') {
        return None;
    }
    // A full oid names itself; a commit that does not exist fails at the first
    // read of its parents. Saves two process spawns per question in a batch.
    if matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(rev.to_ascii_lowercase());
    }
    let out = git_at(repo)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{rev}^{{commit}}"))
        .output_with_deadline(crate::process::GIT_TIMEOUT)
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let oid = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

/// The path of `file` relative to `repo`, refusing anything that could leave
/// the repository.
fn relative_file(repo: &str, file: &str) -> Option<String> {
    let rel = if Path::new(file).is_absolute() {
        relpath_in_repo(repo, file)?
    } else {
        file.to_string()
    };
    let escapes = Path::new(&rel)
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)));
    (!rel.is_empty() && !escapes).then_some(rel)
}

/// Repositories opened and parsed state shared by every question of one run
/// (the single form asks one question; `--batch` asks many).
#[derive(Default)]
pub struct Session {
    resolver: ReceiptResolver,
    auditors: HashMap<String, Result<Auditor, String>>,
}

impl Session {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Answer one `symbol change` question as the JSON object described in the
/// module doc, or an error message for an unreadable repository / commit.
pub fn symbol_change(req: &ChangeRequest) -> Result<Value, String> {
    symbol_change_in(&mut Session::new(), req)
}

/// [`symbol_change`] on a shared [`Session`]: parsed symbol maps, commit
/// lists and opened repositories are reused across questions.
pub fn symbol_change_in(session: &mut Session, req: &ChangeRequest) -> Result<Value, String> {
    if !Path::new(req.repo).is_dir() {
        return Err(format!("repo is not a directory: {}", req.repo));
    }
    let relpath = relative_file(req.repo, req.file)
        .ok_or_else(|| format!("file is not a path inside the repo: {}", req.file))?;
    let oid = resolve_commit(req.repo, req.oid)
        .ok_or_else(|| format!("not a commit in {}: {}", req.repo, req.oid))?;
    let from = match req.from {
        Some(rev) => Some(
            resolve_commit(req.repo, rev)
                .ok_or_else(|| format!("--from is not a commit in {}: {rev}", req.repo))?,
        ),
        None => None,
    };
    let Session {
        resolver, auditors, ..
    } = session;
    let auditor = auditors
        .entry(req.repo.to_string())
        .or_insert_with(|| {
            Auditor::discover(req.repo).map_err(|e| format!("cannot open repo {}: {e}", req.repo))
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let absolute = Path::new(req.repo).join(&relpath);
    let absolute = absolute.to_string_lossy();
    let subject = Subject {
        auditor,
        repo_root: req.repo,
        file: &absolute,
        relpath: &relpath,
        project: "",
        symbol: req.symbol,
    };
    let parents = resolver
        .parents_of(auditor, req.repo, &oid)
        .ok_or_else(|| format!("cannot read the parents of {oid}"))?;
    let merge = parents.len() >= 2;
    let authored = resolver.changed_vs_first_parent(&subject, &oid);
    let author = match authored {
        Some(true) => Some(oid.clone()),
        Some(false) if merge => from
            .as_deref()
            .and_then(|from| merge_author(resolver, &subject, from, &oid)),
        _ => None,
    };
    let author_committed_at = author
        .as_deref()
        .and_then(|a| commit_time_local(auditor, a));
    let summary = match author.as_deref() {
        Some(author) if req.summary => change_summary(resolver, &subject, author),
        _ => None,
    };
    Ok(json!({
        "oid": oid,
        "merge": merge,
        "authored": authored,
        "author": author,
        "author_committed_at": author_committed_at,
        "summary": summary,
    }))
}

/// What `author` changed inside the subject symbol: its span at the first
/// parent against its span at `author`. `None` when either side is not a clean
/// read, `author` is a root commit, or there is no clean one-line summary.
fn change_summary(
    resolver: &mut ReceiptResolver,
    subject: &Subject,
    author: &str,
) -> Option<String> {
    subject.symbol?;
    let parents = resolver.parents_of(subject.auditor, subject.repo_root, author)?;
    let first = parents.first()?;
    let before = resolver.span_text_at(subject, first)?;
    let after = resolver.span_text_at(subject, author)?;
    summarize(&before, &after, dialect_of(subject.relpath))
}

/// Where each symbol of `file` is: `{"file","lines","symbols":{name:[start,end]}}`
/// (1-based inclusive lines), read from the working tree, from the blob at
/// commit `at` when given, or from `text` when the caller holds the bytes (a
/// snapshot taken before a tool changed the file). Names are the witness
/// ledger's, from the receipt module's own derivation ([`symbol_line_spans`]).
/// An error message for an unreadable repo, file or commit, an unsupported
/// language or a parse that is not clean: never a guess.
pub fn symbol_span(
    repo: &str,
    file: &str,
    at: Option<&str>,
    text: Option<Vec<u8>>,
) -> Result<Value, String> {
    if !Path::new(repo).is_dir() {
        return Err(format!("repo is not a directory: {repo}"));
    }
    let relpath = relative_file(repo, file)
        .ok_or_else(|| format!("file is not a path inside the repo: {file}"))?;
    let (bytes, label) = match (text, at) {
        (Some(bytes), _) => (bytes, "snapshot".to_string()),
        (None, None) => {
            let bytes = std::fs::read(Path::new(repo).join(&relpath))
                .map_err(|e| format!("cannot read {relpath}: {e}"))?;
            (bytes, "working-tree".to_string())
        }
        (None, Some(rev)) => {
            let oid = resolve_commit(repo, rev)
                .ok_or_else(|| format!("--at is not a commit in {repo}: {rev}"))?;
            let auditor =
                Auditor::discover(repo).map_err(|e| format!("cannot open repo {repo}: {e}"))?;
            let id = oid
                .parse::<codewitness::ObjectId>()
                .map_err(|_| format!("--at is not a commit in {repo}: {rev}"))?;
            let bytes = auditor
                .file_content_at(Path::new(&relpath), id)
                .map_err(|e| format!("cannot read {relpath} at {rev}: {e}"))?;
            (bytes, oid)
        }
    };
    let absolute = Path::new(repo).join(&relpath);
    let (lines, spans) = symbol_line_spans(&bytes, &absolute.to_string_lossy(), repo, "", &label)
        .ok_or_else(|| {
        format!("no symbol spans for {relpath}: unsupported language or unparseable")
    })?;
    let symbols: serde_json::Map<String, Value> = spans
        .into_iter()
        .map(|(name, start, end)| (name, json!([start, end])))
        .collect();
    Ok(json!({ "file": relpath, "lines": lines, "symbols": symbols }))
}

/// One line of `--batch` input.
#[derive(serde::Deserialize)]
struct BatchLine {
    repo: String,
    file: String,
    #[serde(default)]
    symbol: Option<String>,
    oid: String,
    #[serde(default)]
    from: Option<String>,
    #[serde(default = "yes")]
    summary: bool,
}

fn yes() -> bool {
    true
}

/// `symbol change --batch`: one JSON question per input line, one JSON answer
/// per output line, in the same order. A blank line is skipped; a line that is
/// not a valid question, or whose question cannot be answered, gets
/// `{"error":...}` in its place and never stops the batch. One [`Session`]
/// serves the whole batch, so a file parsed at a commit is parsed once.
pub fn run_batch<R: BufRead, W: Write>(input: R, mut output: W) -> std::io::Result<()> {
    let mut session = Session::new();
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<BatchLine>(&line) {
            Ok(q) => symbol_change_in(
                &mut session,
                &ChangeRequest {
                    repo: &q.repo,
                    file: &q.file,
                    symbol: q.symbol.as_deref(),
                    oid: &q.oid,
                    from: q.from.as_deref(),
                    summary: q.summary,
                },
            )
            .unwrap_or_else(|message| json!({ "error": message })),
            Err(e) => json!({ "error": format!("bad batch line: {e}") }),
        };
        writeln!(output, "{answer}")?;
        output.flush()?;
    }
    Ok(())
}

/// The commit that authored the change merge `merge` carries, judged from the
/// witness at `from`. The change is "the span left the witness's state"; the
/// verdict kind is read off the merge's own state: gone (`Absent`) or other
/// content (`Present` and different). A merge that lands on the witness's own
/// state (a reinstatement, whose real search origin is not `from`), unknown
/// states, and every failed search answer `None`.
fn merge_author(
    resolver: &mut ReceiptResolver,
    subject: &Subject,
    from: &str,
    merge: &str,
) -> Option<String> {
    let base = resolver.state_at(subject, from);
    let now = resolver.state_at(subject, merge);
    if base == SymbolState::Unknown || now == SymbolState::Unknown || now == base {
        return None;
    }
    let pre = |s: &SymbolState| *s == base;
    let gone = now == SymbolState::Absent;
    let pred = |s: &SymbolState| {
        if gone {
            *s == SymbolState::Absent
        } else {
            matches!(s, SymbolState::Present(_)) && *s != base
        }
    };
    resolver
        .authoring_commit(subject, from, merge, &pre, &pred, 0)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = git_at(&dir.to_string_lossy())
            .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(dir: &Path, msg: &str) -> String {
        run(dir, &["add", "-A"]);
        run(dir, &["commit", "-q", "-m", msg]);
        run(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn span_names_a_collision_the_way_the_receipt_resolver_does() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        run(dir, &["init", "-q", "-b", "main"]);
        let src = "fn dup() {\n    1;\n}\n\nfn dup() {\n    2;\n}\n";
        std::fs::write(dir.join("lib.rs"), src).unwrap();
        let c0 = commit(dir, "c0");
        let repo = dir.to_string_lossy().to_string();
        let answer = symbol_span(&repo, "lib.rs", None, None).unwrap();
        assert_eq!(answer["symbols"]["dup"], json!([1, 3]), "{answer}");
        assert_eq!(answer["symbols"]["dup#2"], json!([5, 7]), "{answer}");
        // The resolver reads the very same names: the bare one heads a
        // collision group (Unknown), the `#2` one is the span-later duplicate.
        let auditor = Auditor::discover(&repo).unwrap();
        let abs = dir.join("lib.rs").to_string_lossy().to_string();
        let mut resolver = ReceiptResolver::new();
        let subject = |symbol| Subject {
            auditor: &auditor,
            repo_root: &repo,
            file: &abs,
            relpath: "lib.rs",
            project: "",
            symbol: Some(symbol),
        };
        assert_eq!(
            resolver.state_at(&subject("dup"), &c0),
            SymbolState::Unknown
        );
        assert!(matches!(
            resolver.state_at(&subject("dup#2"), &c0),
            SymbolState::Present(_)
        ));
        assert_eq!(
            resolver.span_text_at(&subject("dup#2"), &c0).as_deref(),
            Some("fn dup() {\n    2;\n}")
        );
    }
}
