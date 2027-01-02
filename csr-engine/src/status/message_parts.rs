//! The message-part index in `status`: whether it is on, how far its build is,
//! which embedding model it holds vectors of, and the share of prompts that are
//! not English, from which that model is chosen.

use std::path::Path;

use serde::Serialize;

use crate::parts::language::{self, Choice};
use crate::parts::store::{folder, PartStore};
use crate::parts::{asked_ranking, models, Asked, PartSettings, Ranking, RANKING_ENV};

#[derive(Serialize)]
pub struct MessagePartsStatus {
    /// `false` with `CSR_MESSAGE_PARTS=0`.
    pub enabled: bool,
    /// The background builder's last word: building, a failed download, its
    /// last pass.
    pub builder: Option<serde_json::Value>,
    /// Conversations and pieces held, and pieces that wait for a vector.
    pub index: serde_json::Value,
    /// Every source is in the words index, so the search answers.
    pub words_complete: bool,
    /// Every piece has its vector too. A measurement waits for this one.
    pub vectors_complete: bool,
    pub embedder: String,
    /// The re-ranker of a question and where it runs on this machine. On the
    /// CPU it says why.
    pub reranker: String,
    /// Which ranking runs, `full` or `quick`, why, and without a GPU how to
    /// choose the other one.
    pub ranking: String,
    /// The line a person is shown when the value of `CSR_PARTS_RANKING` is not
    /// known.
    pub unknown: Option<String>,
    /// The line a person is shown when the large re-ranker runs on the CPU,
    /// which makes a question slower.
    pub slow: Option<String>,
    /// While models are being downloaded: what, how much is left, and the
    /// switch that avoids it.
    pub download: Option<String>,
    /// While an older index is kept, because it alone holds some sessions
    /// whole: where it is, how large, and why.
    pub kept: Option<String>,
    pub size_bytes: u64,
    /// The newest prompts looked at, and how many of them are not English.
    pub prompts: usize,
    pub not_english: usize,
    pub not_english_percent: usize,
    /// `when the model was chosen`, or `now` for an index that was built with a
    /// named model and so never chose.
    pub counted: &'static str,
}

/// Where the re-ranker of `settings` runs, given what the GPU said, and why it
/// is not the GPU when the large one, which that runs, is on the CPU.
fn placed(settings: &PartSettings, gpu: Result<(), String>) -> (String, Option<String>) {
    let (ranker, _) = models::plan(settings, gpu.is_ok());
    match gpu {
        Err(why) if settings.reranker == models::GTE => (format!("{ranker}: {why}"), Some(why)),
        _ => (ranker, None),
    }
}

/// Which ranking runs, why, and without a GPU how to choose the other one.
/// `asked` is `None` where a settings file decides.
fn ranking_line(asked: Option<&Asked>, gpu: bool) -> String {
    let word = |ranking| match ranking {
        Ranking::Full => "full",
        Ranking::Quick => "quick",
    };
    let (ranking, why) = match asked {
        None => return "as the settings file CSR_PARTS_SETTINGS says".to_owned(),
        Some(asked @ Asked::Set(_)) => (asked.ranking(), RANKING_ENV.to_owned()),
        Some(asked @ Asked::Unset(_)) => (asked.ranking(), "the default here".to_owned()),
        Some(asked @ Asked::Unknown(value)) => (
            asked.ranking(),
            format!("{RANKING_ENV}=\"{value}\" is not a value it knows"),
        ),
    };
    let other = match ranking {
        _ if gpu => String::new(),
        Ranking::Full => format!("; {RANKING_ENV}=quick answers faster and finds a little less"),
        Ranking::Quick => format!("; {RANKING_ENV}=full finds more and takes longer"),
    };
    format!("{} ({why}){other}", word(ranking))
}

/// The lines a person is shown after `first`, the status line before them.
fn said(parts: Option<&MessagePartsStatus>) -> impl Iterator<Item = &str> {
    parts
        .into_iter()
        .flat_map(|parts| [&parts.unknown, &parts.slow, &parts.download, &parts.kept])
        .filter_map(Option::as_deref)
}

pub(super) fn eprint_lines(first: &str, parts: Option<&MessagePartsStatus>, offline: Option<&str>) {
    crate::hooks::install_codex::eprint_memory_status();
    eprintln!("{first}");
    if let Some(offline) = offline {
        eprintln!("Offline ready: {offline}");
    }
    for line in said(parts) {
        eprintln!("{line}");
    }
}

pub(super) fn offline_ready(db_path: &Path, daemon_up: bool) -> String {
    crate::parts::offline::status(
        db_path.parent().unwrap_or_else(|| Path::new(".")),
        daemon_up,
    )
}

/// `None` when there is no index.
pub(super) fn gather(db_path: &Path) -> Option<MessagePartsStatus> {
    let asked = std::env::var(crate::parts::RANKING_ENV).ok();
    gather_with(
        db_path,
        crate::parts::models::gpu,
        (asked.as_deref(), crate::parts::NO_GPU_RANKING),
        crate::parts::notice::running_line,
    )
}

fn gather_with(
    db_path: &Path,
    gpu: impl FnOnce() -> Result<(), String>,
    ranking: (Option<&str>, Ranking),
    download: impl FnOnce(&Path) -> Option<String>,
) -> Option<MessagePartsStatus> {
    let data_dir = db_path.parent()?;
    let dir = folder(data_dir);
    let store = PartStore::open_read(&dir).ok()??;
    let stored = store
        .meta("language")
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str::<Choice>(&text).ok());
    let counted = if stored.is_some() {
        "when the model was chosen"
    } else {
        "now"
    };
    let choice = stored.or_else(|| language::choose(&dir, &store).ok());
    let percent = choice.as_ref().map_or(0, Choice::share_percent);
    let gpu = gpu();
    let (value, no_gpu) = ranking;
    let file = PartSettings::settings_file();
    let asked = file
        .is_none()
        .then(|| asked_ranking(value, || gpu.is_ok(), no_gpu));
    let settings = PartSettings::load_from(file, value, || gpu.is_ok(), no_gpu)
        .and_then(|settings| settings.asked_of(&dir));
    let has_gpu = gpu.is_ok();
    let (reranker, why) = match &settings {
        Ok(settings) if crate::parts::enabled() => placed(settings, gpu),
        _ => ("none".to_owned(), None),
    };
    let mut slow = why.map(|why| {
        format!("Message search re-ranks on the CPU, so a question takes longer: {why}.")
    });
    if let (Some(slow), Some(_)) = (&mut slow, &asked) {
        slow.push_str(&format!(
            " {RANKING_ENV}=quick answers faster and finds a little less."
        ));
    }
    let unknown = match &asked {
        Some(Asked::Unknown(value)) => Some(format!(
            "{RANKING_ENV}: \"{value}\" is not a value; full runs. The values are full and quick."
        )),
        _ => None,
    };
    Some(MessagePartsStatus {
        enabled: crate::parts::enabled(),
        builder: crate::parts::background::state(data_dir),
        words_complete: store.words_complete().unwrap_or(false)
            && store.pending_sources().unwrap_or(1) == 0,
        vectors_complete: store.vectors_complete().unwrap_or(false)
            && store.pending_sources().unwrap_or(1) == 0
            && store.waiting().is_ok_and(|waiting| waiting == 0),
        index: store
            .counts()
            .unwrap_or_else(|error| serde_json::json!({ "error": error.to_string() })),
        embedder: settings.map_or_else(
            |error| format!("unknown: {error:#}"),
            |settings| settings.embedder,
        ),
        reranker,
        ranking: ranking_line(asked.as_ref(), has_gpu),
        unknown,
        slow,
        download: download(data_dir),
        kept: crate::parts::aside::line(&dir),
        size_bytes: super::legacy_index::directory_bytes(&dir),
        prompts: choice.as_ref().map_or(0, |choice| choice.prompts),
        not_english: choice.as_ref().map_or(0, |choice| choice.not_english),
        not_english_percent: percent,
        counted,
    })
}
