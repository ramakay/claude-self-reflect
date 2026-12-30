//! Recall over message parts.
//!
//! The chunks of the main database mix the messages of a conversation and cut
//! them at 900 bytes. This index keeps every part of every message apart (what
//! a person or the assistant said, the assistant's thinking, a tool call, a
//! tool's output) and finds the piece that answers, not only its conversation.
//! Each kind is searched on its own, by words and by meaning, and gets an equal
//! share of the rows a re-ranker reads; every hit is shown with the exchange it
//! stands in.
//!
//! The method is that of funes 1.14.0 (huggingface/funes, Apache License 2.0),
//! written again for this engine's store, models and page. See NOTICE.
//!
//! It is an addition: its own folder beside the main database, no change to a
//! table. While the index is not complete, and with `CSR_MESSAGE_PARTS=0`, the
//! chunk search answers as before.

pub(crate) mod aside;
#[cfg(test)]
mod aside_tests;
pub mod background;
pub mod build;
mod changed;
pub mod cli;
pub mod cut;
pub mod follow;
pub mod language;
pub mod link;
#[cfg(target_os = "macos")]
pub mod metal;
pub mod mirrored;
pub mod models;
pub mod notice;
pub mod offline;
pub mod page;
pub mod power;
pub mod reader;
pub mod recall;
pub mod serve;
mod source_pace;
pub mod store;
pub mod vectors;
pub mod words;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

/// The index folder, beside the main database.
pub const DIR: &str = "parts-v1";

/// What stands before the model's name in the index stamp.
const VECTORS: &str = ", vectors ";

/// No page is longer than this, whatever the settings say.
pub const MOST_PAGE_CHARS: usize = 24_000;

fn stamp_of(store: &store::PartStore) -> anyhow::Result<Option<String>> {
    store.meta("stamp")
}

/// What the index in `dir` says it was built with.
fn stamp_in(dir: &std::path::Path) -> anyhow::Result<Option<String>> {
    match store::PartStore::open_read(dir)? {
        Some(store) => stamp_of(&store),
        None => Ok(None),
    }
}

/// `CSR_MESSAGE_PARTS=0` turns the index and its search off.
pub fn enabled() -> bool {
    enabled_from(std::env::var("CSR_MESSAGE_PARTS").ok().as_deref())
}

fn enabled_from(value: Option<&str>) -> bool {
    value.map(str::trim) != Some("0")
}

/// What a part is. The numbers are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Kind {
    Text = 1,
    Thinking = 2,
    ToolUse = 3,
    ToolResult = 4,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Text, Kind::Thinking, Kind::ToolUse, Kind::ToolResult];

    pub(crate) fn from_u8(value: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| *kind as u8 == value)
            .unwrap_or(Kind::ToolResult)
    }

    /// The word the page uses for it.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Thinking => "thinking",
            Kind::ToolUse => "tool call",
            Kind::ToolResult => "tool output",
        }
    }
}

/// Who wrote a part. The numbers are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Role {
    User = 1,
    Assistant = 2,
    /// The harness, a tool or a system message.
    Other = 3,
}

impl Role {
    pub(crate) fn from_u8(value: u8) -> Self {
        match value {
            1 => Role::User,
            2 => Role::Assistant,
            _ => Role::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Other => "system",
        }
    }
}

/// A part's place in an exchange. The numbers are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Turn {
    None = 0,
    /// Words a person sent, which open an exchange.
    Prompt = 1,
    /// Words the assistant said. The last ones before the next prompt close it.
    Answer = 2,
}

impl Turn {
    pub(crate) fn from_u8(value: u8) -> Self {
        match value {
            1 => Turn::Prompt,
            2 => Turn::Answer,
            _ => Turn::None,
        }
    }
}

/// The order in which what stands around the hits is offered the room left on
/// the page. Each is shown whole if it fits; only then are turns shortened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fill {
    /// Everything of the first hit, then of the second.
    Hit,
    /// Shortest first, so the most are shown.
    Short,
    /// Frame turns hit by hit, then the other pieces of an exchange by rank.
    Turns,
    /// The other pieces of an exchange by rank, then frame turns hit by hit.
    Rows,
}

/// `full` or `quick`: which re-ranking a question gets.
pub const RANKING_ENV: &str = "CSR_PARTS_RANKING";

/// What a machine without a GPU gets while [`RANKING_ENV`] is unset. This line
/// alone changes it. Quick, because a full question takes about 12 seconds on
/// 8 virtual cores and a quick one 2.5.
pub const NO_GPU_RANKING: Ranking = Ranking::Quick;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ranking {
    /// The large re-ranker reads the whole pool.
    Full,
    /// The small re-ranker alone: faster, and it finds a little less.
    Quick,
}

/// What [`RANKING_ENV`] comes to on a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Set(Ranking),
    Unset(Ranking),
    /// A value that is neither word. It gives the full ranking.
    Unknown(String),
}

impl Asked {
    pub fn ranking(&self) -> Ranking {
        match self {
            Asked::Set(ranking) | Asked::Unset(ranking) => *ranking,
            Asked::Unknown(_) => Ranking::Full,
        }
    }
}

/// Read `value` of [`RANKING_ENV`]. `gpu` is asked only where the answer
/// depends on it.
pub fn asked_ranking(value: Option<&str>, gpu: impl FnOnce() -> bool, no_gpu: Ranking) -> Asked {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some("full") => Asked::Set(Ranking::Full),
        Some("quick") => Asked::Set(Ranking::Quick),
        Some(other) => Asked::Unknown(other.to_owned()),
        None if no_gpu == Ranking::Full || gpu() => Asked::Unset(Ranking::Full),
        None => Asked::Unset(no_gpu),
    }
}

/// Every number and model the search is made of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PartSettings {
    // What the index is built with. A change builds it again.
    /// Characters of one piece, and how many it shares with the one before.
    pub piece_chars: usize,
    pub overlap_chars: usize,
    /// Key of the embedding model, one of [`models::EMBEDDERS`], or
    /// [`language::AUTO`]: chosen from the store's prompts when its index is
    /// first built, and kept.
    pub embedder: String,

    // How a question is answered.
    /// Rows read from each list of each kind.
    pub depth: usize,
    pub rank_constant: usize,
    /// Rows the re-ranker reads, in equal shares per group of kinds.
    pub pool: usize,
    /// Rows each other wording of a question adds to the pool. All wordings
    /// share the sum evenly.
    pub wording_rows: usize,
    pub shares: Vec<Vec<Kind>>,
    /// How many rows each group puts in at its turn. A group past the end of
    /// this list puts in one.
    pub share_rows: Vec<usize>,
    /// Key of the re-ranker, one of [`models::RERANKERS`]. Empty: none, the
    /// joined order stands.
    pub reranker: String,
    /// A small re-ranker that orders the pool first, so `reranker` reads only
    /// its best `second_rows`. The rest follow in the small one's order. Empty:
    /// one step.
    pub first_reranker: String,
    pub second_rows: usize,
    /// Tokens of a question and a piece together.
    pub rerank_tokens: usize,
    /// Hits shown when the caller names no limit.
    pub kept: usize,

    // How the page is filled.
    /// Hits of one exchange are shown as one entry. The page holds the same
    /// texts as without it; only the later hits' own headings go.
    pub merge_exchanges: bool,
    /// One place an exchange: later pieces of the same exchange join the first
    /// and the freed places go to other exchanges.
    pub group_exchanges: bool,
    /// A copy of a text already on the page takes no place of its own; the
    /// conversation that holds it is named beside the first one.
    pub collapse_copies: bool,
    /// The page never holds more characters than this.
    pub page_chars: usize,
    pub fill: Fill,
    /// The longest one frame turn may be. 0: no limit but the page's.
    pub turn_chars: usize,
    /// A turn is not shortened below this; without the room it is left out.
    pub least_turn_chars: usize,
}

impl Default for PartSettings {
    fn default() -> Self {
        Self {
            piece_chars: 1_200,
            overlap_chars: 150,
            embedder: language::AUTO.to_owned(),
            depth: 30,
            rank_constant: 60,
            pool: 30,
            wording_rows: 6,
            shares: Kind::ALL.iter().map(|kind| vec![*kind]).collect(),
            share_rows: Vec::new(),
            reranker: "gte-reranker-modernbert-base".to_owned(),
            first_reranker: String::new(),
            second_rows: 12,
            rerank_tokens: 512,
            kept: 8,
            merge_exchanges: true,
            group_exchanges: false,
            collapse_copies: true,
            page_chars: 20_000,
            fill: Fill::Hit,
            turn_chars: 0,
            least_turn_chars: 160,
        }
    }
}

impl PartSettings {
    /// The built-in settings with the ranking [`RANKING_ENV`] asks for, or
    /// those of the JSON file `CSR_PARTS_SETTINGS` names, as it stands: a
    /// measuring seam. A file that cannot be read is an error, so a measurement
    /// never runs on other settings than it says.
    pub fn load() -> anyhow::Result<Self> {
        let asked = std::env::var(RANKING_ENV).ok();
        let gpu = || models::gpu().is_ok();
        Self::load_from(Self::settings_file(), asked.as_deref(), gpu, NO_GPU_RANKING)
    }

    pub(crate) fn settings_file() -> Option<std::path::PathBuf> {
        std::env::var_os("CSR_PARTS_SETTINGS")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    }

    pub(crate) fn load_from(
        file: Option<std::path::PathBuf>,
        ranking: Option<&str>,
        gpu: impl FnOnce() -> bool,
        no_gpu: Ranking,
    ) -> anyhow::Result<Self> {
        let Some(path) = file else {
            let mut settings = Self::default();
            if asked_ranking(ranking, gpu, no_gpu).ranking() == Ranking::Quick {
                settings.reranker = models::ETTIN.to_owned();
            }
            return Ok(settings);
        };
        let read = std::fs::read(&path)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(serde_json::from_slice::<Self>(&bytes)?));
        read.map_err(|e| e.context(format!("settings file {}", path.display())))
    }

    /// The settings a question is answered with: the model is the one the index
    /// under `data_dir` holds vectors of, whatever else names another, because
    /// a question can only be compared with vectors of its own model.
    pub fn for_questions(data_dir: &std::path::Path) -> anyhow::Result<Self> {
        Self::load()?.asked_of(&store::folder(data_dir))
    }

    pub(crate) fn asked_of(mut self, dir: &std::path::Path) -> anyhow::Result<Self> {
        if let Some(stamp) = stamp_in(dir)? {
            if let Some((_, model)) = stamp.rsplit_once(VECTORS) {
                self.embedder = model.to_owned();
            }
        }
        Ok(self)
    }

    /// The settings a builder starts from. Where the choice of embedder is left
    /// to the store, the model an index in `dir` with the same cut was built
    /// with stands. An index not yet named, or cut in another way, chooses anew.
    pub(crate) fn kept_with(&self, dir: &std::path::Path) -> anyhow::Result<Self> {
        let mut settings = self.clone();
        if settings.embedder == language::AUTO {
            let cut = format!(
                ", piece {}, overlap {}",
                self.piece_chars, self.overlap_chars
            );
            // The stamp names the model last (`index_stamp`).
            let named = stamp_in(dir)?.and_then(|stamp| {
                let (held, model) = stamp.rsplit_once(VECTORS)?;
                held.ends_with(&cut).then(|| model.to_owned())
            });
            if let Some(model) = named {
                settings.embedder = model;
            }
        }
        Ok(settings)
    }

    /// Take the store's choice, and keep it with the index.
    pub(crate) fn keep(
        &mut self,
        store: &store::PartStore,
        choice: language::Choice,
    ) -> anyhow::Result<()> {
        store.set_meta("language", &serde_json::to_string(&choice)?)?;
        self.embedder = choice.embedder;
        // The index was opened for writing with these settings, so only the
        // model's name in its stamp changes.
        let held = stamp_of(store)?.context("an index without a stamp")?;
        let (cut, _) = held
            .rsplit_once(VECTORS)
            .context("an index stamp without a model")?;
        store.set_meta("stamp", &format!("{cut}{VECTORS}{}", self.embedder))?;
        // The words went in before the model, and its filler list, was chosen.
        store.fit_lengths(&self.embedder)
    }

    /// The most characters a page may hold. No setting lifts it over
    /// [`MOST_PAGE_CHARS`].
    pub(crate) fn page_limit(&self) -> usize {
        self.page_chars.min(MOST_PAGE_CHARS)
    }

    /// Names everything the stored pieces and vectors depend on.
    pub(crate) fn index_stamp(&self, format: &str) -> String {
        format!(
            "format {format}, piece {}, overlap {}{VECTORS}{}",
            self.piece_chars, self.overlap_chars, self.embedder
        )
    }

    /// The share group of a kind. A kind no group names is not searched.
    pub(crate) fn group_of(&self, kind: Kind) -> Option<usize> {
        self.shares.iter().position(|group| group.contains(&kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_zero_turns_the_search_off() {
        assert!(enabled_from(None));
        assert!(enabled_from(Some("1")));
        assert!(enabled_from(Some("")));
        assert!(!enabled_from(Some("0")));
        assert!(!enabled_from(Some(" 0 ")));
    }

    #[test]
    fn the_ranking_switch_reads_full_quick_and_nothing() {
        let both = [Ranking::Full, Ranking::Quick];
        for no_gpu in both {
            for gpu in [true, false] {
                for (value, ranking) in [("full", Ranking::Full), (" quick ", Ranking::Quick)] {
                    let asked = asked_ranking(Some(value), || gpu, no_gpu);
                    assert_eq!(asked, Asked::Set(ranking));
                }
                let odd = asked_ranking(Some("fast"), || gpu, no_gpu);
                assert_eq!(odd, Asked::Unknown("fast".to_owned()));
                assert_eq!(odd.ranking(), Ranking::Full);
            }
            for unset in [None, Some("")] {
                // A GPU runs the full ranking; without one the constant says.
                let with = asked_ranking(unset, || true, no_gpu);
                assert_eq!(with, Asked::Unset(Ranking::Full));
                let without = asked_ranking(unset, || false, no_gpu);
                assert_eq!(without, Asked::Unset(no_gpu));
            }
        }
    }

    #[test]
    fn quick_is_the_small_re_ranker_alone_and_a_settings_file_wins() {
        let load = |file, value, gpu: bool, no_gpu| {
            PartSettings::load_from(file, value, || gpu, no_gpu).unwrap()
        };
        let quick = PartSettings {
            reranker: "ettin-reranker-32m-v1".to_owned(),
            ..PartSettings::default()
        };
        assert_eq!(load(None, Some("quick"), true, Ranking::Full), quick);
        assert_eq!(load(None, None, false, Ranking::Quick), quick);
        // What ships: quick without a GPU.
        assert_eq!(load(None, None, false, NO_GPU_RANKING), quick);
        let full = PartSettings::default();
        assert_eq!(load(None, Some("full"), false, Ranking::Quick), full);
        assert_eq!(load(None, None, false, Ranking::Full), full);
        assert_eq!(load(None, None, true, Ranking::Quick), full);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, r#"{"pool": 15}"#).unwrap();
        let held = load(Some(file), Some("quick"), false, Ranking::Quick);
        assert_eq!(held, PartSettings { pool: 15, ..full });
    }

    #[test]
    fn a_settings_file_changes_what_it_names_and_refuses_a_typo() {
        let some: PartSettings = serde_json::from_str(r#"{"pool": 15, "fill": "turns"}"#).unwrap();
        assert_eq!((some.pool, some.fill, some.kept), (15, Fill::Turns, 8));
        assert!(serde_json::from_str::<PartSettings>(r#"{"pol": 15}"#).is_err());
    }

    #[test]
    fn the_stamp_changes_with_what_is_stored_and_with_nothing_else() {
        let base = PartSettings::default();
        let asks = PartSettings {
            pool: 12,
            reranker: String::new(),
            page_chars: 9_000,
            ..base.clone()
        };
        assert_eq!(base.index_stamp("1"), asks.index_stamp("1"));
        let cuts = PartSettings {
            piece_chars: 900,
            ..base.clone()
        };
        assert_ne!(base.index_stamp("1"), cuts.index_stamp("1"));
        assert_ne!(base.index_stamp("1"), base.index_stamp("2"));
    }

    #[test]
    fn every_kind_has_its_own_share_by_default() {
        let settings = PartSettings::default();
        let groups: Vec<_> = Kind::ALL.map(|k| settings.group_of(k)).to_vec();
        assert_eq!(groups, [Some(0), Some(1), Some(2), Some(3)]);
        for kind in Kind::ALL {
            assert_eq!(Kind::from_u8(kind as u8), kind);
        }
    }
}
