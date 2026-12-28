use super::{item::Provider, Lane};
use anyhow::{ensure, Result};

fn family(name: &str, family: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part.eq_ignore_ascii_case(family))
}

fn option_value<'a>(
    arg: &'a str,
    next: Option<&'a str>,
    short: &str,
    long: &str,
) -> Option<&'a str> {
    if arg == short || arg == long {
        next
    } else if let Some(value) = arg.strip_prefix(short) {
        Some(value.trim_start_matches('='))
    } else {
        arg.strip_prefix(long)?.strip_prefix('=')
    }
}

fn overrides(lane: &Lane) -> impl Iterator<Item = (&str, &str)> {
    lane.args.iter().enumerate().filter_map(|(i, arg)| {
        let next = lane.args.get(i + 1).map(String::as_str);
        if let Some(model) = option_value(arg, next, "-m", "--model") {
            return Some(("model", model));
        }
        let (key, value) = option_value(arg, next, "-c", "--config")?.split_once('=')?;
        Some((unquote(key), unquote(value)))
    })
}

fn unquote(value: &str) -> &str {
    value.trim().trim_matches(['\'', '"'])
}

pub(super) fn check_default(
    provider: Provider,
    lane: &Lane,
    model: &str,
    seat: bool,
) -> Result<()> {
    ensure!(
        provider == Provider::Codex
            && !seat
            && family(model, "sol")
            && overrides(lane).all(|(key, value)| key != "model" || family(value, "sol")),
        "the default sol lane must launch a Codex Sol worker"
    );
    Ok(())
}

pub(super) fn requires_architecture(
    provider: Provider,
    name: &str,
    lane: &Lane,
    model: &str,
    seat: bool,
) -> bool {
    provider == Provider::Codex
        && !seat
        && (family(name, "astra")
            || family(model, "astra")
            || overrides(lane).any(|(key, value)| key == "model" && family(value, "astra")))
}

pub(super) fn check_architecture_lane(lane: &Lane, model: &str) -> Result<()> {
    ensure!(
        !lane.allow_unguarded,
        "architecture requires a guarded Codex lane"
    );
    ensure!(
        !lane.args.iter().any(|arg| arg.starts_with("-C")
            || arg.starts_with("-p")
            || arg.starts_with("--cd")
            || arg.starts_with("--profile")
            || arg.starts_with("--add-dir")
            || arg == "--ignore-user-config")
            && !lane.args.iter().enumerate().any(|(index, arg)| {
                let next = lane.args.get(index + 1).map(String::as_str);
                arg == "--disable=hooks" || (arg == "--disable" && next == Some("hooks"))
            })
            && overrides(lane).all(|(key, _)| { !key.contains("hooks") }),
        "architecture lane arguments must keep the approved worktree and Codex profile"
    );
    ensure!(
        family(model, "astra") && overrides(lane).all(|(key, _)| key != "model"),
        "the owner must approve an explicit Astra model with no model overrides"
    );
    Ok(())
}

/// Returns the effort flag to add when the lane does not already set it in argv.
pub(super) fn effort(
    provider: Provider,
    name: &str,
    lane: &Lane,
    model: &str,
    seat: bool,
) -> Result<Option<&'static str>> {
    if provider != Provider::Codex || seat {
        return Ok(None);
    }
    if name != "sol" && !family(model, "sol") {
        return Ok(None);
    }
    let mut explicit = false;
    for (_, value) in overrides(lane).filter(|(key, _)| *key == "model_reasoning_effort") {
        ensure!(
            matches!(value, "medium" | "high"),
            "Sol worker effort must be medium or high"
        );
        explicit = true;
    }
    if explicit {
        return Ok(None);
    }
    match lane.effort.as_deref().unwrap_or("medium") {
        "medium" => Ok(Some("medium")),
        "high" => Ok(Some("high")),
        _ => anyhow::bail!("Sol worker effort must be medium or high"),
    }
}
