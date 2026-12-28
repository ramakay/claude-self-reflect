use super::instrument::{CHANGES, CONFUSED_TITLE, LOST_TITLE, MONOLOGUE, SHOULD_BE_TITLE};

/// A card's tier (PANE_RULES.md #3): 0 is never folded, 1 never folds and stays small, 2 folds
/// into the stack row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardSpec {
    /// The titles a `CardRegion` of this card carries.
    pub titles: &'static [&'static str],
    pub tier: u8,
    /// Its `STACKABLE` index when it folds into the stack.
    pub stack: Option<usize>,
}
/// Every card the picture draws. A card not listed here fails the pane contract suite.
pub const CARD_REGISTRY: &[CardSpec] = &[
    super::header::SPEC,
    CardSpec {
        titles: &[super::goals::TITLE],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &["hero"],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &["stack"],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &["Context"],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &["Agents", "Dreams"],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &[MONOLOGUE],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &[CHANGES],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &[super::bridge_card::TITLE],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &[super::bridge_section::BRIDGE_TITLE],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &["figure facts"],
        tier: 0,
        stack: None,
    },
    CardSpec {
        titles: &["notice"],
        tier: 1,
        stack: None,
    },
    CardSpec {
        titles: &["agents"],
        tier: 1,
        stack: None,
    },
    CardSpec {
        titles: &["help"],
        tier: 1,
        stack: None,
    },
    CardSpec {
        titles: &[CONFUSED_TITLE],
        tier: 2,
        stack: Some(0),
    },
    CardSpec {
        titles: &[SHOULD_BE_TITLE],
        tier: 2,
        stack: Some(1),
    },
    CardSpec {
        titles: &[LOST_TITLE],
        tier: 2,
        stack: None,
    },
    CardSpec {
        titles: &["Where the work stands", "This session"],
        tier: 2,
        stack: Some(2),
    },
    CardSpec {
        titles: &["CSR performance"],
        tier: 2,
        stack: Some(3),
    },
];
