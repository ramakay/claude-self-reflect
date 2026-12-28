//! Which embedding model a store gets, from what its people type.
//!
//! bge-small reads English only and is the better one there; multilingual-e5
//! reads a hundred languages. The choice is made once, when the index is first
//! built, from the newest prompts, and is kept with the index: the vectors of
//! two models cannot be compared. A later change of language is shown in the
//! status and rebuilds nothing by itself.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use super::store::PartStore;
use super::{Kind, Role, Turn};

/// The name of the choice in [`super::PartSettings::embedder`].
pub const AUTO: &str = "auto";
pub(super) const ENGLISH: &str = "bge-small-en-v1.5";
pub(super) const MANY: &str = "multilingual-e5-small";

/// Prompts looked at, the newest first.
const PROMPTS: usize = 500;
/// With fewer than this the share says nothing.
const ENOUGH: usize = 20;
/// From this share of other languages on, in percent.
const SHARE: usize = 20;
/// Shorter prompts are commands, not language.
const WORDS: usize = 4;
const CHARACTERS: usize = 6;

/// What was found, kept with the index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub embedder: String,
    pub prompts: usize,
    pub not_english: usize,
}

impl Choice {
    /// The share of the prompts looked at that are not English.
    pub fn share_percent(&self) -> usize {
        (self.not_english * 100)
            .checked_div(self.prompts)
            .unwrap_or(0)
    }
}

/// `text` outside code fences and code spans.
fn prose(text: &str) -> String {
    text.split("```")
        .step_by(2)
        .flat_map(|outside| outside.split('`').step_by(2))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a script writes without spaces between words.
fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

/// Whether a prompt is in another language than English. `None` for one too
/// short to tell. A detector that is not sure counts as English: a line of
/// names and commands must not make a store multilingual.
fn is_foreign(prompt: &str) -> Option<bool> {
    let prose = prose(prompt);
    let unspaced = prose.chars().filter(|c| is_unspaced(*c)).count();
    let words = prose
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count();
    if unspaced < CHARACTERS && words < WORDS {
        return None;
    }
    let sure = whatlang::detect(&prose).filter(whatlang::Info::is_reliable);
    Some(sure.is_some_and(|info| info.lang() != whatlang::Lang::Eng))
}

/// The choice for prompts given from the newest to the oldest.
fn decide(prompts: impl Iterator<Item = String>) -> Choice {
    let told: Vec<bool> = prompts
        .filter_map(|prompt| is_foreign(&prompt))
        .take(PROMPTS)
        .collect();
    let not_english = told.iter().filter(|foreign| **foreign).count();
    let many = told.len() >= ENOUGH && not_english * 100 >= SHARE * told.len();
    Choice {
        embedder: if many { MANY } else { ENGLISH }.to_owned(),
        prompts: told.len(),
        not_english,
    }
}

/// Read the index in `dir`, whose words are in and whose vectors are not, and
/// choose. A subagent's prompts are an agent's words and do not count.
pub fn choose(dir: &Path, store: &PartStore) -> Result<Choice> {
    let db = Connection::open_with_flags(dir.join("parts.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(30))?;
    let mut stmt = db.prepare(
        "SELECT DISTINCT b.conv, b.seq, b.at FROM bodies b JOIN convs c ON c.id = b.conv
         WHERE b.turn = ?1 AND b.role = ?2 AND b.kind = ?3 AND c.conversation_id NOT LIKE 'agent-%'
         ORDER BY b.at DESC, b.conv, b.seq",
    )?;
    let kinds = [Turn::Prompt as u8, Role::User as u8, Kind::Text as u8];
    let places = stmt.query_map(kinds, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
    let mut failed = None;
    let prompts = places.map_while(|place| {
        let read = place
            .map_err(anyhow::Error::from)
            .and_then(|(conv, seq)| store.spoken(conv, seq));
        match read {
            Ok(parts) => Some(
                parts
                    .iter()
                    .map(|part| part.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Err(error) => {
                failed = Some(error);
                None
            }
        }
    });
    let choice = decide(prompts);
    failed.map_or(Ok(choice), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGLISH_PROMPTS: [&str; 5] = [
        "Why does the walnut door stick in summer, and what should we do about it?",
        "Please look at the failing test again and tell me what changed since yesterday.",
        "We decided to keep the old hinge, so remove the new one from the drawing.",
        "Can you explain how the release script waits for the tarball?",
        "Run the whole test suite and report every failure with its first line.",
    ];
    const PORTUGUESE_PROMPTS: [&str; 5] = [
        "Por que a porta de nogueira emperra no verão e o que devemos fazer?",
        "Olhe de novo o teste que está falhando e me diga o que mudou desde ontem.",
        "Decidimos manter a dobradiça antiga, então remova a nova do desenho.",
        "Você pode explicar como o script de publicação espera pelo arquivo?",
        "Rode todos os testes e relate cada falha com a primeira linha dela.",
    ];
    const CHINESE_PROMPTS: [&str; 5] = [
        "为什么胡桃木门在夏天会卡住，我们应该怎么办？",
        "请再看一下失败的测试，告诉我从昨天到现在改了什么。",
        "我们决定保留旧的铰链，所以把新的从图纸上去掉。",
        "你能解释一下发布脚本是怎么等待压缩包的吗？",
        "运行全部测试，并报告每个失败和它的第一行。",
    ];

    /// `count` prompts, `foreign` of every ten from `other`.
    fn store(count: usize, foreign: usize, other: [&str; 5]) -> Choice {
        decide((0..count).map(|i| {
            let from = if i % 10 < foreign {
                other
            } else {
                ENGLISH_PROMPTS
            };
            from[(i / 2) % 5].to_owned()
        }))
    }

    #[test]
    fn an_english_store_gets_the_english_model() {
        let choice = store(60, 0, CHINESE_PROMPTS);
        assert_eq!((choice.prompts, choice.not_english), (60, 0));
        assert_eq!(choice.embedder, ENGLISH);
    }

    #[test]
    fn chinese_and_portuguese_stores_get_the_other_one() {
        for other in [CHINESE_PROMPTS, PORTUGUESE_PROMPTS] {
            let choice = store(60, 10, other);
            assert_eq!(choice.embedder, MANY, "{choice:?}");
            assert_eq!(choice.not_english, 60, "{choice:?}");
        }
    }

    #[test]
    fn one_in_ten_is_not_enough_and_three_in_ten_are() {
        for other in [CHINESE_PROMPTS, PORTUGUESE_PROMPTS] {
            let some = store(100, 1, other);
            assert_eq!((some.not_english, some.embedder.as_str()), (10, ENGLISH));
            let more = store(100, 3, other);
            assert_eq!((more.not_english, more.embedder.as_str()), (30, MANY));
        }
    }

    #[test]
    fn code_and_commands_do_not_count_as_a_language() {
        let prompts = [
            "fix `parseConfig` in src/config.ts, it throws on an empty file\n```ts\nexport const lê = (não: string) => não ?? 'você está aqui';\n```",
            "error[E0502]: cannot borrow `*self` as mutable because it is also borrowed as immutable, please fix it",
            "cargo nextest run --lib parts::page fails with exit code 101, have a look",
            "add a --json flag to the status command and print the same fields",
            "ls -la /usr/local/bin && uname -a",
        ];
        let choice = decide((0..50).map(|i| prompts[i % 5].to_owned()));
        assert_eq!(choice.embedder, ENGLISH, "{choice:?}");
        assert!(choice.not_english * 10 <= choice.prompts, "{choice:?}");
    }

    #[test]
    fn too_few_prompts_and_short_ones_decide_nothing() {
        let few = store(19, 10, CHINESE_PROMPTS);
        assert_eq!((few.prompts, few.embedder.as_str()), (19, ENGLISH));
        assert_eq!(store(20, 10, CHINESE_PROMPTS).embedder, MANY);
        for short in [
            "continue",
            "yes do it",
            "好的",
            "继续",
            "sim, faça",
            "`cargo test`",
        ] {
            assert_eq!(is_foreign(short), None, "{short}");
        }
    }

    #[test]
    fn only_the_newest_prompts_count() {
        let newest = (0..500).map(|i| PORTUGUESE_PROMPTS[i % 5].to_owned());
        let older = (0..5_000).map(|i| ENGLISH_PROMPTS[i % 5].to_owned());
        let choice = decide(newest.chain(older));
        assert_eq!((choice.prompts, choice.embedder.as_str()), (500, MANY));
    }
}
