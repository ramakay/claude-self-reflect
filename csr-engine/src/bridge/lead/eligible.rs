//! S12 part 2b and 16.1: the model capability ladder gate (WP1). See DESIGN.md 6 and 16.1.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use super::{
    identity::{self, TranscriptLookup},
    policy::{Effort, Policy, FILE_NAME},
    BridgeStore, Origin, Provider,
};

#[cfg(test)]
#[path = "eligible_tests.rs"]
mod eligible_tests;

const CODEX_TAIL_BYTES: u64 = 512 * 1024;
const CODEX_HEAD_BYTES: u64 = 64 * 1024;

/// Model and effort observed for a session or seat at decision time.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelFacts {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub source: &'static str,
}

/// Capability tier class derived from the model ladder (`worker` = rungs 1-3, `lead` = rungs 4-5).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Worker,
    Lead,
}

#[allow(dead_code)]
impl Class {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Lead => "lead",
        }
    }
}

/// Result of judging `ModelFacts` against `Policy::ladder`.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Judgment {
    pub rung: Option<u8>,
    pub class: Option<Class>,
    pub eligible: bool,
    pub reason: String,
}

#[allow(dead_code)]
impl Judgment {
    /// Capability value on [0.0, 1.0] for election scoring (DESIGN.md 16.2: rung 5 = 1.0, rung 4 = 0.5).
    pub(crate) fn capability_score(&self) -> f64 {
        match self.rung {
            Some(5) => 1.0,
            Some(4) => 0.5,
            _ => 0.0,
        }
    }

    pub(crate) fn as_result(&self) -> std::result::Result<u8, &str> {
        if self.eligible {
            if let Some(rung) = self.rung {
                return Ok(rung);
            }
        }
        Err(&self.reason)
    }
}

/// Extract an effort keyword from the final alphanumeric segment of a model id (e.g. `gemini-4-neon-high`).
#[allow(dead_code)]
pub(crate) fn effort_from_model_name(model: &str) -> Option<Effort> {
    model
        .split(|c: char| !c.is_alphanumeric())
        .rfind(|s| !s.is_empty())
        .and_then(Effort::parse)
}

/// Read a session's model and effort from its vendor-specific live sources at decision time.
#[allow(dead_code)]
pub(crate) fn facts(
    keep: &Path,
    db: &BridgeStore,
    origin: &Origin,
    run_model: Option<&str>,
) -> ModelFacts {
    facts_with_lookup(keep, db, origin, run_model, TranscriptLookup::Discover)
}

pub(in crate::bridge) fn facts_with_lookup(
    keep: &Path,
    db: &BridgeStore,
    origin: &Origin,
    run_model: Option<&str>,
    lookup: TranscriptLookup,
) -> ModelFacts {
    match origin.provider {
        Provider::Claude => claude_facts(keep, &origin.session, lookup),
        Provider::Codex => codex_facts(keep, db, origin, lookup),
        Provider::Pi => ModelFacts {
            model: None,
            effort: None,
            source: "Pi receiver only",
        },
        Provider::Agy => agy_facts(db, origin, run_model),
    }
}

fn claude_facts(keep: &Path, session: &str, lookup: TranscriptLookup) -> ModelFacts {
    if !crate::companion::paths::valid_id(session) {
        return ModelFacts {
            model: None,
            effort: None,
            source: "none",
        };
    }
    let (model, source, tail) = identity::current_claude_model_with_source(keep, session, lookup);
    ModelFacts {
        model,
        effort: tail.effort,
        source,
    }
}

fn codex_facts(
    keep: &Path,
    db: &BridgeStore,
    origin: &Origin,
    _lookup: TranscriptLookup,
) -> ModelFacts {
    // The Codex rollout read is not a Claude transcript walk: both fix/s4-names and
    // fix/s4-parent-room read it on every path, and the brief needs it to judge a
    // Codex session whose model is not yet recorded.
    let db_model = identity::load(db, origin).ok().and_then(|info| info.model);
    let (rollout_model, rollout_effort) = codex_rollout_facts(keep, &origin.session);
    if let Some(model) = db_model {
        return ModelFacts {
            model: Some(model),
            effort: rollout_effort,
            source: "bridge_session_models",
        };
    }
    if let Some(model) = rollout_model {
        return ModelFacts {
            model: Some(model),
            effort: rollout_effort,
            source: "codex rollout",
        };
    }
    ModelFacts {
        model: None,
        effort: rollout_effort,
        source: "none",
    }
}

fn agy_facts(db: &BridgeStore, origin: &Origin, run_model: Option<&str>) -> ModelFacts {
    if let Some(model) = run_model.and_then(identity::safe_model) {
        let effort = effort_from_model_name(&model).map(|e| e.as_str().to_owned());
        return ModelFacts {
            model: Some(model),
            effort,
            source: "run --model",
        };
    }
    if let Some(model) = identity::load(db, origin).ok().and_then(|info| info.model) {
        let effort = effort_from_model_name(&model).map(|e| e.as_str().to_owned());
        return ModelFacts {
            model: Some(model),
            effort,
            source: "hook modelName",
        };
    }
    ModelFacts {
        model: None,
        effort: None,
        source: "none",
    }
}

fn codex_sessions_dirs(keep: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push = |p: PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(data) = keep.parent() {
        push(data.join(".codex/sessions"));
    }
    if let Some(env_dir) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        push(PathBuf::from(env_dir).join("sessions"));
    }
    if let Some(home) = keep.parent().and_then(|d| d.parent()) {
        push(home.join(".codex/sessions"));
    }
    if let Some(home) = dirs::home_dir() {
        push(crate::hooks::install_codex::codex_home(&home).join("sessions"));
    }
    dirs
}

fn codex_rollout_facts(keep: &Path, session: &str) -> (Option<String>, Option<String>) {
    if !crate::companion::paths::valid_id(session) {
        return (None, None);
    }
    let Some((path, _)) = codex_sessions_dirs(keep)
        .into_iter()
        .filter(|d| d.is_dir())
        .find_map(|dir| super::super::codex::worker_rollout(&dir, session, 0.0))
    else {
        return (None, None);
    };
    read_codex_rollout_facts(&path)
}

#[derive(Default)]
struct RolloutScan {
    model: Option<String>,
    effort: Option<String>,
    meta_model: Option<String>,
    meta_effort: Option<String>,
}

impl RolloutScan {
    fn take_record(&mut self, v: &serde_json::Value) {
        let payload = &v["payload"];
        if !payload.is_object() {
            return;
        }
        match v["type"].as_str() {
            Some("turn_context") => {
                if self.model.is_none() {
                    self.model = payload["model"].as_str().and_then(identity::safe_model);
                }
                if self.effort.is_none() {
                    self.effort = payload["effort"]
                        .as_str()
                        .or_else(|| payload["reasoning_effort"].as_str())
                        .and_then(identity::safe_effort);
                }
            }
            Some("session_meta") => {
                if self.meta_model.is_none() {
                    self.meta_model = payload["model"].as_str().and_then(identity::safe_model);
                }
                if self.meta_effort.is_none() {
                    self.meta_effort = payload["effort"]
                        .as_str()
                        .or_else(|| payload["reasoning_effort"].as_str())
                        .and_then(identity::safe_effort);
                }
            }
            _ => {}
        }
    }
}

fn read_codex_rollout_facts(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(mut file) = File::open(path) else {
        return (None, None);
    };
    let Ok(meta) = file.metadata() else {
        return (None, None);
    };
    let len = meta.len();
    let mut scan = RolloutScan::default();
    if file
        .seek(SeekFrom::Start(len.saturating_sub(CODEX_TAIL_BYTES)))
        .is_ok()
    {
        let mut tail = Vec::new();
        if (&mut file)
            .take(CODEX_TAIL_BYTES)
            .read_to_end(&mut tail)
            .is_ok()
        {
            for line in tail.rsplit(|c| *c == b'\n') {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
                    continue;
                };
                scan.take_record(&v);
                if scan.model.is_some() && scan.effort.is_some() {
                    break;
                }
            }
        }
    }
    if (scan.model.is_none() || scan.effort.is_none())
        && len > CODEX_TAIL_BYTES
        && file.seek(SeekFrom::Start(0)).is_ok()
    {
        let mut head = Vec::new();
        if (&mut file)
            .take(CODEX_HEAD_BYTES)
            .read_to_end(&mut head)
            .is_ok()
        {
            for line in head.split(|c| *c == b'\n') {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
                    continue;
                };
                scan.take_record(&v);
            }
        }
    }
    (
        scan.model.or(scan.meta_model),
        scan.effort.or(scan.meta_effort),
    )
}

/// Pure model-ladder evaluation against `policy.ladder` (no hardcoded model names).
#[allow(dead_code)]
pub(crate) fn judge(policy: &Policy, facts: &ModelFacts) -> Judgment {
    let Some(model) = facts
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    else {
        return Judgment {
            rung: None,
            class: None,
            eligible: false,
            reason: format!(
                "unknown model (source: {}): only lead-class models (rung >= {}) may lead; see {}",
                facts.source, policy.ladder.lead_min_rung, FILE_NAME
            ),
        };
    };

    let tokens: Vec<String> = model
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let explicit_effort = facts
        .effort
        .as_deref()
        .and_then(Effort::parse)
        .or_else(|| effort_from_model_name(model));

    let mut best: Option<(u8, String, Effort)> = None;
    let mut matched_family = false;
    let mut lowest_required_min: Option<Effort> = None;

    for rule in &policy.ladder.rules {
        let family_lower = rule.family.trim().to_ascii_lowercase();
        if family_lower.is_empty() || !tokens.iter().any(|tok| tok == &family_lower) {
            continue;
        }
        matched_family = true;
        let effective_effort = explicit_effort
            .unwrap_or_else(|| rule.default_effort.unwrap_or(policy.ladder.default_effort));
        let min_ok = rule.min_effort.is_none_or(|min| effective_effort >= min);
        let max_ok = rule.max_effort.is_none_or(|max| effective_effort <= max);
        if min_ok && max_ok {
            if best.as_ref().is_none_or(|(rung, _, _)| rule.rung > *rung) {
                best = Some((rule.rung, family_lower, effective_effort));
            }
        } else if !min_ok {
            if let Some(min) = rule.min_effort {
                lowest_required_min = Some(match lowest_required_min {
                    Some(prev) if prev <= min => prev,
                    _ => min,
                });
            }
        }
    }

    if let Some((rung, family, used_effort)) = best {
        let eligible = rung >= policy.ladder.lead_min_rung;
        let class = Some(if eligible { Class::Lead } else { Class::Worker });
        let effort_note = if let Some(exp) = explicit_effort {
            format!("effort {}", exp.as_str())
        } else {
            format!("default effort {}", used_effort.as_str())
        };
        let reason = if eligible {
            format!(
                "{model} ({family}, {effort_note}) is rung {rung} ({} class; source: {})",
                Class::Lead.as_str(),
                facts.source
            )
        } else {
            format!(
                "{model} ({family}, {effort_note}) is rung {rung} ({} class, requires rung >= {}; source: {}; ladder in {FILE_NAME})",
                Class::Worker.as_str(),
                policy.ladder.lead_min_rung,
                facts.source
            )
        };
        return Judgment {
            rung: Some(rung),
            class,
            eligible,
            reason,
        };
    }

    if matched_family {
        let effort_text = explicit_effort.map_or("unreadable", Effort::as_str);
        let req_note = lowest_required_min
            .map(|min| format!(" (requires effort >= {})", min.as_str()))
            .unwrap_or_default();
        return Judgment {
            rung: None,
            class: None,
            eligible: false,
            reason: format!(
                "{model} with effort {effort_text} does not qualify on the ladder{req_note} (source: {}; ladder in {FILE_NAME})",
                facts.source
            ),
        };
    }

    Judgment {
        rung: None,
        class: None,
        eligible: false,
        reason: format!(
            "unknown model {model} (source: {}): not on ladder in {FILE_NAME}",
            facts.source
        ),
    }
}
