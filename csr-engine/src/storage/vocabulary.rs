//! The measured frame vocabulary of a store's reflections, shared by every
//! process through the meta table and cached in each `Storage`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::injection::specificity::CommonTerms;

/// Frame terms drift slowly (they are the writers' templates), so a
/// measurement stands this long before any process re-measures it.
const REMEASURE_AFTER: Duration = Duration::from_secs(6 * 60 * 60);

/// Characters of each reflection measured: the excerpt the prompt hook renders.
const EXCERPT_CHARS: i64 = 300;

/// Meta key holding the last measurement, so a hook process reads ~300 terms
/// instead of re-scanning every reflection (~120 ms on 10.7k rows).
const META_KEY: &str = "specificity_common_terms_v1";

pub(super) type CommonTermsCache = Mutex<Option<(Instant, Arc<CommonTerms>)>>;

#[derive(serde::Serialize, serde::Deserialize)]
struct Stored {
    measured_at: String,
    excerpts: usize,
    terms: Vec<String>,
}

impl super::Storage {
    /// Frame terms of this store's renderable reflections (episodes are JSON
    /// and never rendered as text, so they are left out). Read from this
    /// store's cache, else from the shared measurement in meta, else measured
    /// and shared; a measurement older than [`REMEASURE_AFTER`] is redone. A
    /// failed read measures nothing, which leaves only the structural rules.
    pub fn reflection_common_terms(&self) -> Arc<CommonTerms> {
        self.common_terms_cached_or_measured(false)
    }

    /// Measure now and share the result, whatever the caches hold. The
    /// daemon calls this on a timer inside the validity window, so a prompt
    /// render only ever reads a cached copy.
    pub fn refresh_reflection_common_terms(&self) -> Arc<CommonTerms> {
        self.common_terms_cached_or_measured(true)
    }

    fn common_terms_cached_or_measured(&self, remeasure: bool) -> Arc<CommonTerms> {
        // The cache lock covers the lookup and the publish only. The reads and
        // the write below can wait for SQLite, and a render reading the cache
        // must never queue behind them.
        if !remeasure {
            if let Some((at, terms)) = self.cached_terms() {
                if at.elapsed() < REMEASURE_AFTER {
                    return terms;
                }
            }
        }
        let now = chrono::Utc::now();
        let shared = (!remeasure)
            .then(|| self.get_meta(META_KEY).ok().flatten())
            .flatten()
            .and_then(|raw| serde_json::from_str::<Stored>(&raw).ok())
            .filter(|stored| {
                chrono::DateTime::parse_from_rfc3339(&stored.measured_at).is_ok_and(|at| {
                    (now - at.with_timezone(&chrono::Utc))
                        .to_std()
                        .is_ok_and(|age| age < REMEASURE_AFTER)
                })
            });
        let terms = match shared {
            Some(stored) => Arc::new(CommonTerms::from_measurement(stored.terms, stored.excerpts)),
            None => {
                let measured = Arc::new(self.measure_common_terms());
                if self.vocabulary_writes {
                    let stored = Stored {
                        measured_at: now.to_rfc3339(),
                        excerpts: measured.excerpts,
                        terms: measured.terms().map(str::to_owned).collect(),
                    };
                    if let Ok(raw) = serde_json::to_string(&stored) {
                        let _ = self.set_meta(META_KEY, &raw);
                    }
                }
                measured
            }
        };
        *self
            .common_terms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((Instant::now(), terms.clone()));
        terms
    }

    /// Whether this store's cache holds a measurement, so a render reads it
    /// without touching the database.
    #[cfg(test)]
    pub(crate) fn common_terms_are_cached(&self) -> bool {
        self.cached_terms().is_some()
    }

    fn cached_terms(&self) -> Option<(Instant, Arc<CommonTerms>)> {
        self.common_terms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn measure_common_terms(&self) -> CommonTerms {
        let excerpts: Vec<String> = self
            .with_connection(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT substr(content, 1, ?1) FROM reflections
                     WHERE tags NOT LIKE '%\"session_episode\"%'",
                )?;
                let rows = stmt
                    .query_map([EXCERPT_CHARS], |r| r.get::<_, String>(0))?
                    .filter_map(Result::ok)
                    .collect();
                Ok(rows)
            })
            .unwrap_or_default();
        CommonTerms::measure(excerpts.iter().map(String::as_str))
    }
}
