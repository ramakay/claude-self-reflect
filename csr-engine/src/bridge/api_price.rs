//! The price table for API lanes, in one place. Dollars per million tokens (MTok), base input and
//! output, from <https://platform.claude.com/docs/en/about-claude/pricing> as read on
//! [`AS_OF`]. Update the rows and the date together; `bridge run --dry` says the date next to
//! every figure it derives from here.
//!
//! The figures are a first-turn estimate, not a bill: the cap on the lane (`cap_usd`) is the
//! ceiling, and `claude -p` reports the real cost (`total_cost_usd`).

/// When the table was read from the pricing page.
pub const AS_OF: &str = "2026-12-05";
pub const SOURCE: &str = "https://platform.claude.com/docs/en/about-claude/pricing";

/// One model's base prices in dollars per MTok. `long` holds the prices that apply to a prompt of
/// more than the given number of tokens, for the models that tier by prompt length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub model: &'static str,
    pub input: f64,
    pub output: f64,
    pub long: Option<Tier>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tier {
    pub over_tokens: u64,
    pub input: f64,
    pub output: f64,
}

const fn flat(model: &'static str, input: f64, output: f64) -> Price {
    Price {
        model,
        input,
        output,
        long: None,
    }
}

/// The models an API lane is likely to name. A model not here has no estimate: `--dry` then says
/// so and shows the cap only.
pub const TABLE: &[Price] = &[
    flat("claude-fable-5-2", 8., 40.),
    flat("claude-opus-5-5", 4., 20.),
    flat("claude-opus-5", 5., 25.),
    flat("claude-sonnet-5-5", 2., 10.),
    flat("claude-sonnet-5", 2., 10.),
    Price {
        model: "claude-haiku-5-5",
        input: 0.10,
        output: 0.50,
        long: Some(Tier {
            over_tokens: 100_000,
            input: 0.50,
            output: 2.50,
        }),
    },
    flat("claude-haiku-4-5", 1., 5.),
];

/// The cheapest current model: the one the setup step's 1-token limits call uses.
pub const CHEAPEST: &str = "claude-haiku-5-5";

/// A model id without a trailing `-YYYYMMDD` snapshot date.
fn base_id(model: &str) -> &str {
    match model.rsplit_once('-') {
        Some((head, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => model,
    }
}

pub fn price(model: &str) -> Option<Price> {
    let id = base_id(model);
    TABLE.iter().copied().find(|p| p.model == id)
}

impl Price {
    /// Dollars per MTok of input for a prompt of `tokens`.
    pub fn input_rate(&self, tokens: u64) -> f64 {
        match self.long {
            Some(t) if tokens > t.over_tokens => t.input,
            _ => self.input,
        }
    }

    /// What the first turn's input costs: `tokens` at the input rate.
    pub fn first_turn_input(&self, tokens: u64) -> f64 {
        tokens as f64 * self.input_rate(tokens) / 1_000_000.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brief_costs_its_tokens_at_the_input_rate() {
        let sonnet = price("claude-sonnet-5-5").unwrap();
        // 5,363 tokens at $2 / MTok.
        assert!((sonnet.first_turn_input(5_363) - 0.010_726).abs() < 1e-9);
        let opus = price("claude-opus-5-5").unwrap();
        assert!((opus.first_turn_input(1_000_000) - 4.).abs() < 1e-9);
    }

    #[test]
    fn a_dated_snapshot_id_finds_its_base_model_and_an_unknown_one_has_no_price() {
        assert_eq!(
            price("claude-haiku-4-5-20251001").map(|p| p.model),
            Some("claude-haiku-4-5")
        );
        assert_eq!(price("claude-nope-9"), None);
        assert_eq!(price(""), None);
    }

    #[test]
    fn haiku_5_5_prices_long_prompts_higher_and_the_cheapest_is_in_the_table() {
        let haiku = price("claude-haiku-5-5").unwrap();
        assert_eq!(haiku.input_rate(100_000), 0.10);
        assert_eq!(haiku.input_rate(100_001), 0.50);
        assert!(price(CHEAPEST).is_some());
        let cheapest = TABLE.iter().map(|p| p.input).fold(f64::MAX, f64::min);
        assert_eq!(price(CHEAPEST).unwrap().input, cheapest);
    }

    #[test]
    fn the_table_is_dated() {
        assert_eq!(AS_OF.len(), 10);
        assert!(AS_OF.starts_with("20"));
    }
}
