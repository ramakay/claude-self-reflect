use super::*;
use rusqlite::{params, OptionalExtension};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct LeadInfo {
    pub origin: Origin,
    pub harness: String,
    pub model: Option<String>,
    pub role: String,
    pub label: String,
}

pub(crate) fn label(provider: Provider, model: Option<&str>) -> String {
    let harness = harness(provider);
    let Some(model) = model.and_then(safe_model) else {
        return harness.to_owned();
    };
    let lower = model.to_ascii_lowercase();
    let family = [
        "Orchestrator",
        "Neon",
        "Astra",
        "Opus",
        "Sonnet",
        "Haiku",
        "Fable",
    ]
    .into_iter()
    .find(|word| {
        lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|s| s == word.to_ascii_lowercase())
    });
    format!("{harness} ({})", family.unwrap_or(&model))
}

pub(crate) fn format_node_label(
    provider: Provider,
    model: Option<&str>,
    role: Option<&str>,
) -> String {
    let base = label(provider, model);
    match role.map(str::trim).filter(|s| !s.is_empty()) {
        Some(role) => format!("{base} · {role}"),
        None => base,
    }
}

pub(crate) fn harness(provider: Provider) -> &'static str {
    match provider {
        Provider::Agy => "AGY",
        Provider::Codex => "Codex",
        Provider::Claude => "Claude Code",
    }
}

fn safe_model(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 96
        || !raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".:/_- ".contains(&c))
    {
        return None;
    }
    let (clean, hits) = super::super::sanitize::sanitize_summary(raw).ok()?;
    (hits == 0).then_some(clean)
}

pub(in crate::bridge) fn observe(
    db: &BridgeStore,
    origin: &Origin,
    model: Option<&str>,
) -> Result<()> {
    let Some(model) = model.and_then(safe_model) else {
        return Ok(());
    };
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO bridge_session_models(session,model) VALUES (?1,?2)
            ON CONFLICT(session) DO UPDATE SET model=excluded.model WHERE model!=excluded.model",
            params![origin.session, model],
        )?;
        Ok(())
    })
}

pub(crate) fn recover_claude_from_usage(keep: &Path, session: &str) -> Option<String> {
    if !crate::companion::paths::valid_id(session) {
        return None;
    }
    let path = keep
        .join(crate::companion::usage::FOLDER)
        .join(format!("{session}.json"));
    let v = crate::companion::paths::read_json(&path);
    v["model"]["id"]
        .as_str()
        .or_else(|| v["model"]["display_name"].as_str())
        .or_else(|| v["model"].as_str())
        .and_then(safe_model)
}

pub(super) fn claude_transcript_model(projects: &Path, session: &str) -> Result<Option<String>> {
    use std::io::{Read, Seek, SeekFrom};
    if !crate::companion::paths::valid_id(session) {
        return Ok(None);
    }
    let crate::mcp::tools::ConversationLookup::Found(path, _) =
        crate::mcp::tools::find_conversation_file(projects, session, None)
    else {
        return Ok(None);
    };
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(512 * 1024)))?;
    let mut bytes = Vec::new();
    file.take(512 * 1024).read_to_end(&mut bytes)?;
    for line in bytes.rsplit(|c| *c == b'\n') {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if v["type"] == "assistant" && v["isSidechain"] != true {
            if let Some(model) = v["message"]["model"].as_str().and_then(safe_model) {
                return Ok(Some(model));
            }
        }
    }
    Ok(None)
}

pub(super) fn projects_dirs(keep: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data) = keep.parent() {
        if let Some(home) = data.parent() {
            dirs.push(home.join(".claude/projects"));
        }
        dirs.push(data.join("projects"));
    }
    if let Some(home) = dirs::home_dir() {
        let p = home.join(".claude/projects");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs
}

pub(super) fn recover_claude_with_keep(
    db: &BridgeStore,
    keep: Option<&Path>,
    projects: Option<&Path>,
    origin: &Origin,
) -> Result<Option<String>> {
    if origin.provider != Provider::Claude {
        return Ok(None);
    }
    if let Some(model) = load(db, origin)?.model {
        return Ok(Some(model));
    }
    let mut found = None;
    if let Some(projects) = projects {
        found = claude_transcript_model(projects, &origin.session)
            .ok()
            .flatten();
    }
    if found.is_none() {
        if let Some(keep) = keep {
            for dir in projects_dirs(keep) {
                if dir.is_dir() {
                    if let Some(model) = claude_transcript_model(&dir, &origin.session)
                        .ok()
                        .flatten()
                    {
                        found = Some(model);
                        break;
                    }
                }
            }
        }
    }
    if found.is_none() {
        if let Some(keep) = keep {
            found = recover_claude_from_usage(keep, &origin.session);
        }
    }
    if let Some(ref model) = found {
        let _ = observe(db, origin, Some(model));
    }
    Ok(found)
}

pub(super) fn load(db: &BridgeStore, origin: &Origin) -> Result<LeadInfo> {
    let model: Option<String> = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT model FROM bridge_session_models WHERE session=?",
            [&origin.session],
            |r| r.get(0),
        )
        .optional()?)
    })?;
    Ok(LeadInfo {
        origin: origin.clone(),
        harness: harness(origin.provider).into(),
        role: "lead".into(),
        label: label(origin.provider, model.as_deref()),
        model,
    })
}

pub(crate) fn load_with_keep(
    keep: &Path,
    db: &BridgeStore,
    projects: Option<&Path>,
    origin: &Origin,
) -> Result<LeadInfo> {
    let mut info = load(db, origin)?;
    if info.model.is_none() && origin.provider == Provider::Claude {
        if let Some(model) = recover_claude_with_keep(db, Some(keep), projects, origin)? {
            info.label = label(origin.provider, Some(&model));
            info.model = Some(model);
        }
    }
    Ok(info)
}
