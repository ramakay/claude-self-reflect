//! Template compilation and HTML rendering for the journal server.
//!
//! Templates are compiled into the binary with `include_str!` (same
//! precedent as `dream::report`'s `report_template.html.jinja`), so the
//! server has no runtime asset directory to find, ship, or be tricked into
//! reading from.
//!
//! Every template is registered under a `.html` name, which is what makes
//! minijinja's default auto-escape callback treat every `{{ }}` as HTML and
//! escape it. That is the whole XSS story for this surface: item text,
//! symbol names, file paths and project names all originate in a real
//! codebase and a real transcript, and none of them are trusted.
//!
//! Nothing here panics. Template compilation happens once behind a
//! `OnceLock` and a failure is returned as an error the routes turn into a
//! 500 — the daemon hosts this server, and a panicking render must never be
//! able to take a background loop with it.

use std::sync::OnceLock;

use anyhow::{anyhow, Result};
use minijinja::Environment;
use serde::Serialize;

use super::state::{BoardView, CorrectionsView, DetailView, ResolveReceipt};

const LAYOUT: &str = include_str!("layout.html.jinja");
const LANDING: &str = include_str!("landing.html.jinja");
const DREAMS: &str = include_str!("dreams.html.jinja");
const DETAIL: &str = include_str!("detail.html.jinja");
const NOTICE: &str = include_str!("notice.html.jinja");
const CORRECTIONS: &str = include_str!("corrections.html.jinja");

const LAYOUT_NAME: &str = "layout.html";
const LANDING_NAME: &str = "landing.html";
const DREAMS_NAME: &str = "dreams.html";
const DETAIL_NAME: &str = "detail.html";
const NOTICE_NAME: &str = "notice.html";
const CORRECTIONS_NAME: &str = "corrections.html";

/// One week-dream as rendered. Hypothesis is optional (clause drops).
#[derive(Debug, Clone, Serialize)]
pub struct WeekDreamView {
    pub title: String,
    pub hypothesis: Option<String>,
    pub how: Vec<String>,
    pub project: String,
    pub href: String,
    pub kind_label: String,
}

/// The week-dreams home. The curator's #1 speaks as THE next move; the
/// rest are demoted to runners-up. Empty is abstention, not a missing log.
#[derive(Debug, Clone, Serialize, Default)]
pub struct DreamsHomeView {
    pub next_move: Option<WeekDreamView>,
    pub runners_up: Vec<WeekDreamView>,
}

impl DreamsHomeView {
    pub fn from_week(dreams: Vec<crate::journal::week::WeekDream>) -> Self {
        let mut views = dreams.into_iter().map(|d| WeekDreamView {
            title: d.title,
            hypothesis: d.hypothesis,
            how: d.how,
            project: d.project,
            href: format!("/dream/{}", d.item_id),
            kind_label: d.kind_label.to_string(),
        });
        Self {
            next_move: views.next(),
            runners_up: views.collect(),
        }
    }
}

/// A 404 / 500 / kill-switch page. Kept in the same visual register as the
/// real pages so an error never looks like a broken deploy.
#[derive(Debug, Clone, Serialize)]
pub struct NoticeView {
    pub status: String,
    pub heading: String,
    pub detail: String,
}

impl NoticeView {
    pub fn not_found(path: &str) -> Self {
        Self {
            status: "404".to_string(),
            heading: "No such page".to_string(),
            // `path` is escaped by the template; it is never used to touch
            // the filesystem, a query, or a process.
            detail: format!("Nothing is served at {path}."),
        }
    }

    pub fn unknown_dream(id: &str) -> Self {
        Self {
            status: "404".to_string(),
            heading: "No dream with that id".to_string(),
            detail: format!(
                "{id} does not match any item currently in the feed. Ids are recomputed from the \
                 stored item text, so a link can go stale when the item is completed or reworded."
            ),
        }
    }

    pub fn feed_error(reason: &str) -> Self {
        Self {
            status: "500".to_string(),
            heading: "The feed could not be read".to_string(),
            detail: format!(
                "The dream feed query failed: {reason}. Nothing is rendered from a partial read."
            ),
        }
    }

    pub fn bad_request(reason: &str) -> Self {
        Self {
            status: "400".to_string(),
            heading: "That request does not parse".to_string(),
            detail: reason.to_string(),
        }
    }

    /// A detail page whose composed sections could not be read.
    ///
    /// This is the degraded page codex X4 finding 9 requires: the failure is
    /// named, and the page says explicitly that the missing sections are
    /// missing *because of the failure*. Rendering the ordinary detail
    /// template here would assert that no request, completion or night thread
    /// is on record — a claim a failed read has proved nothing about.
    pub fn detail_error(item: &str, reason: &str) -> Self {
        Self {
            status: "500".to_string(),
            heading: "This dream could not be composed".to_string(),
            detail: format!(
                "Reading the stored rows behind {item:?} failed: {reason}. Nothing below is \
                 rendered from this failed read — no brief, no plan, no AST comparison and no \
                 churn are shown, and their absence here is the error, not evidence that the \
                 rows are missing."
            ),
        }
    }

    pub fn forbidden(reason: &str) -> Self {
        Self {
            status: "403".to_string(),
            heading: "That write was refused".to_string(),
            detail: format!("{reason} Nothing was written."),
        }
    }

    pub fn too_large(limit: usize) -> Self {
        Self {
            status: "413".to_string(),
            heading: "That request body is too large".to_string(),
            detail: format!(
                "This surface accepts at most {limit} bytes on a write. The body was not parsed \
                 and nothing was written."
            ),
        }
    }

    /// A write that did not happen, with the reason. Never dressed up as a
    /// success.
    pub fn write_refused(reason: &str) -> Self {
        Self {
            status: "409".to_string(),
            heading: "No verdict was recorded".to_string(),
            detail: reason.to_string(),
        }
    }

    /// A write that DID happen, reported from its receipt. Every number here
    /// is a count of rows actually written.
    pub fn recorded(receipt: &ResolveReceipt) -> Self {
        Self {
            status: "200".to_string(),
            heading: "Verdict recorded".to_string(),
            detail: format!(
                "{} recorded as {} on {:?} — {} written against session {}, origin {}. \
                 This records what you asserted; no automated check verified the code.",
                receipt.action,
                receipt.status,
                receipt.item,
                projection_pluralize(receipt.chunks, "resolution row"),
                receipt.origin_session,
                receipt.origin,
            ),
        }
    }
}

fn projection_pluralize(count: usize, noun: &str) -> String {
    crate::dream::report::pluralize(count, noun)
}

static ENV: OnceLock<std::result::Result<Environment<'static>, String>> = OnceLock::new();

fn build_env() -> std::result::Result<Environment<'static>, String> {
    let mut env = Environment::new();
    for (name, source) in [
        (LAYOUT_NAME, LAYOUT),
        (LANDING_NAME, LANDING),
        (DREAMS_NAME, DREAMS),
        (DETAIL_NAME, DETAIL),
        (NOTICE_NAME, NOTICE),
        (CORRECTIONS_NAME, CORRECTIONS),
    ] {
        env.add_template(name, source)
            .map_err(|e| format!("compiling journal template {name}: {e}"))?;
    }
    Ok(env)
}

fn env() -> Result<&'static Environment<'static>> {
    match ENV.get_or_init(build_env) {
        Ok(env) => Ok(env),
        Err(message) => Err(anyhow!("{message}")),
    }
}

fn render<T: Serialize>(template: &str, view: &T) -> Result<String> {
    let tmpl = env()?
        .get_template(template)
        .map_err(|e| anyhow!("loading journal template {template}: {e}"))?;
    tmpl.render(minijinja::context! { view => minijinja::Value::from_serialize(view) })
        .map_err(|e| anyhow!("rendering journal template {template}: {e}"))
}

pub fn board(view: &BoardView) -> Result<String> {
    render(LANDING_NAME, view)
}

pub fn dreams_home(view: &DreamsHomeView) -> Result<String> {
    render(DREAMS_NAME, view)
}

pub fn detail(view: &DetailView) -> Result<String> {
    render(DETAIL_NAME, view)
}

pub fn notice(view: &NoticeView) -> Result<String> {
    render(NOTICE_NAME, view)
}

pub fn corrections(view: &CorrectionsView) -> Result<String> {
    render(CORRECTIONS_NAME, view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::state::{board_feed_of, build_board, sample_cluster, test_now, BoardFeed};

    use crate::storage::dream_items::DreamItemGrade;

    fn adverse(id: &str) -> crate::storage::dream_clusters::DreamCluster {
        sample_cluster(
            id,
            "csr",
            DreamItemGrade::ItemGrade,
            "anchor_obsolete",
            Some("abcdef1234567890"),
            "2026-08-09T12:00:00Z",
            "todo",
            "2026-08-01T09:00:00Z",
            1,
        )
    }

    fn board_html(feed: &BoardFeed) -> String {
        board(&build_board(feed, None, test_now())).expect("render")
    }

    /// Ban 1, 3 and 4: no manila fill (cream is the card surface, not the
    /// ground), no literal radius outside the two tokens, nothing non-flat.
    #[test]
    fn the_stylesheet_obeys_the_four_design_bans() {
        let html = board_html(&board_feed_of(vec![adverse("c00")]));
        let css = &html[..html.find("</style>").expect("stylesheet")];
        for banned in [
            "linear-gradient",
            "radial-gradient",
            "box-shadow",
            "backdrop-filter",
            "text-shadow",
        ] {
            assert!(!css.contains(banned), "flat only: {banned} is banned");
        }
        // Radius comes only from the two tokens (10px pane / 8px tile); no
        // rule states a literal radius of its own.
        assert!(css.contains("--radius-pane: 10px;"));
        assert!(css.contains("--radius-tile: 8px;"));
        for (i, _) in css.match_indices("border-radius:") {
            let rest = &css[i + "border-radius:".len()..];
            assert!(
                rest.trim_start().starts_with("var(--radius-"),
                "border-radius must come from a radius token, found: {}",
                rest.chars().take(40).collect::<String>()
            );
        }
        for rem_radius in [
            "border-radius: 999px",
            "border-radius: 1.25rem",
            "border-radius: 0.75rem",
        ] {
            assert!(
                !css.contains(rem_radius),
                "radius must stay <= 3px: {rem_radius}"
            );
        }
        // No manila / beige / tan fill anywhere. Cream (#F2F0E6) is the card
        // surface by design and is deliberately not in this list.
        for manila in [
            "#f5f0e1", "#faf3e0", "#f0e6d2", "#e8dcc0", "bisque", "wheat", "tan;",
        ] {
            assert!(
                !css.to_lowercase().contains(manila),
                "manila-family fill {manila} is banned on every surface"
            );
        }
    }
}
