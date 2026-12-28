//! `csr-engine vindex parts` and `vindex parts-trace`: build the message-part
//! index by hand, and write every stage of a search for a comparison.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result};

use super::recall::{Question, Search};
use super::store::{folder, PartStore};
use super::{build, language, models, PartSettings};
use crate::search::cross_project::same_project_family;
use crate::storage::Storage;

fn data_dir(db_path: &Path) -> &Path {
    db_path.parent().unwrap_or_else(|| Path::new("."))
}

/// Build the index to the end and say what was done, on stderr.
pub fn build_by_hand(db_path: &Path, threads: usize) -> Result<()> {
    if !super::enabled() {
        eprintln!("CSR: message parts are off (CSR_MESSAGE_PARTS=0)");
        return Ok(());
    }
    if super::background::is_child() {
        return super::background::child(db_path, threads);
    }
    let storage = Storage::open(db_path)?;
    match build::build_now(&storage, data_dir(db_path), threads)? {
        Some(report) => eprintln!("CSR: message parts {}", serde_json::to_string(&report)?),
        None => eprintln!("CSR: message parts: another builder is at work"),
    }
    Ok(())
}

/// Say which embedding model this store would get if it chose now, from the
/// prompts its index holds, and which model the index has. Builds and changes
/// nothing. An index built with a named model keeps it, so this is the only way
/// to see what the rule says about such a store.
pub fn choose_model(db_path: &Path) -> Result<()> {
    let dir = folder(data_dir(db_path));
    let store =
        PartStore::open_read(&dir)?.context("no message-part index to read prompts from")?;
    let choice = language::choose(&dir, &store)?;
    let held = PartSettings::for_questions(data_dir(db_path))?.embedder;
    println!(
        "{}",
        serde_json::json!({
            "would_choose": choice.embedder,
            "prompts": choice.prompts,
            "not_english": choice.not_english,
            "share_percent": choice.share_percent(),
            "index_has": held,
        })
    );
    Ok(())
}

/// The strings of a list in a question's row; none when it is not there.
fn strings(asked: &serde_json::Value, name: &str) -> Vec<String> {
    let list = asked[name].as_array();
    list.into_iter()
        .flatten()
        .filter_map(|text| text.as_str().map(str::to_owned))
        .collect()
}

/// Ask every question of a JSON-lines file (`id`, `question`, and if there are
/// any `alternates`, `exact` and `project`) and write each stage's rows as JSON
/// lines: the shape of the bench's exports, with the stored part and its
/// transcript line in place of a message number. `wording` is the one that found
/// and scored the row, 0 for the question. The stage `hits` is the final order.
/// Rows the search tool keeps off its page (resolved, outdated, CSR's own text)
/// are not taken out here.
pub fn trace(db_path: &Path, questions: &Path, out: &Path) -> Result<()> {
    let settings = PartSettings::for_questions(data_dir(db_path))?;
    let store = PartStore::open_read(&folder(data_dir(db_path)))?.context("no index")?;
    let held = models::loaded(&settings)?;
    let search = Search {
        store: &store,
        models: &held,
        settings: &settings,
        threads: models::default_threads(),
    };
    let mut out = std::io::BufWriter::new(std::fs::File::create(out)?);
    for line in std::io::BufReader::new(std::fs::File::open(questions)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let asked: serde_json::Value = serde_json::from_str(&line)?;
        let text = asked["question"].as_str().context("a question")?;
        let (others, literals) = (strings(&asked, "alternates"), strings(&asked, "exact"));
        let question = Question {
            text,
            others: &others,
            literals: &literals,
            limit: settings.kept,
        };
        let project = asked["project"].as_str().filter(|name| *name != "all");
        let family = |_: &str, other: &str| {
            other == build::NOTES
                || project.is_none_or(|project| same_project_family(project, other))
        };
        let scope = project
            .is_some()
            .then_some(&family as &dyn Fn(&str, &str) -> bool);
        let found = search.run(&question, scope, &|_, _| Ok(Default::default()))?;
        let hits = found.hits.iter().enumerate();
        let hits = hits.map(|(rank, hit)| ("hits", 0, 0, rank, hit.piece.id, hit.score));
        let rows = found.trace.rows.iter().copied().chain(hits);
        for (stage, wording, group, rank, piece, score) in rows {
            let place = store.place_of(piece)?;
            let row = serde_json::json!({
                "id": asked["id"], "stage": stage, "wording": wording, "group": group,
                "rank": rank, "score": score, "piece_id": piece, "place": place,
            });
            writeln!(out, "{row}")?;
        }
        let times = serde_json::json!({
            "id": asked["id"], "stage": "times",
            "search_ms": found.search_ms, "model_ms": found.model_ms,
        });
        writeln!(out, "{times}")?;
    }
    out.flush()?;
    Ok(())
}
