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
        return format!("{harness} (model unknown)");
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

pub(super) fn harness(provider: Provider) -> &'static str {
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

pub(super) fn recover_claude(db: &BridgeStore, projects: &Path, origin: &Origin) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    if origin.provider != Provider::Claude
        || load(db, origin)?.model.is_some()
        || !crate::companion::paths::valid_id(&origin.session)
    {
        return Ok(());
    }
    let crate::mcp::tools::ConversationLookup::Found(path, _) =
        crate::mcp::tools::find_conversation_file(projects, &origin.session, None)
    else {
        return Ok(());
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
            if let Some(model) = v["message"]["model"].as_str() {
                return observe(db, origin, Some(model));
            }
        }
    }
    Ok(())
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
