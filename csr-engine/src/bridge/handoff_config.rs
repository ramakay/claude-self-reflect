//! Read and edit the owner-only setting without reformatting bridge.toml.

use std::{fs, io, io::Write, path::Path};

use anyhow::{Context, Result};
use toml::de::DeTable;

use super::schema::{Config, Defaults};
use crate::companion::private;

const TEMPLATE: &str = include_str!("bridge.toml");

/// Create the owner file on first opt-in without replacing a concurrent edit.
pub(crate) fn ensure_default(keep: &Path) -> Result<()> {
    let path = keep.join("bridge.toml");
    if path.try_exists()? {
        return Ok(());
    }
    private::ensure_dir(keep, keep)?;
    let mut file = tempfile::NamedTempFile::new_in(keep)?;
    file.write_all(TEMPLATE.as_bytes())?;
    match file.persist_noclobber(&path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error).with_context(|| format!("write {}", path.display())),
    }
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(input) => Ok(Some(input)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

pub(crate) fn defaults(keep: &Path) -> Result<Defaults> {
    let path = keep.join("bridge.toml");
    let input = read(&path)?;
    let config: Config = toml::from_str(input.as_deref().unwrap_or(TEMPLATE))
        .with_context(|| path.display().to_string())?;
    Ok(config.defaults)
}

pub(crate) fn set(keep: &Path, on: bool) -> Result<()> {
    let path = keep.join("bridge.toml");
    let previous = read(&path)?;
    let input = previous.as_deref().unwrap_or(TEMPLATE);
    let updated = edit(input, on).with_context(|| path.display().to_string())?;
    if previous.as_deref() != Some(updated.as_str()) {
        private::write_atomic(&path, &updated, keep)?;
    }
    Ok(())
}

fn edit(input: &str, on: bool) -> Result<String> {
    let mut updated = input.to_owned();
    let parsed = DeTable::parse(input)?;
    // Both the key and the value spans come from the parser. Text that merely looks
    // like a setting inside a comment or a string cannot be changed here.
    let (_, defaults) = parsed
        .get_ref()
        .iter()
        .find(|(key, _)| key.get_ref().as_ref() == "defaults")
        .context("missing defaults table")?;
    let fields = defaults
        .get_ref()
        .as_table()
        .context("invalid defaults table")?;
    let span = defaults.span();
    if let Some((_, value)) = fields
        .iter()
        .find(|(key, _)| key.get_ref().as_ref() == "auto_handoff")
    {
        value
            .get_ref()
            .as_bool()
            .context("auto_handoff must be a boolean")?;
        updated.replace_range(value.span(), if on { "true" } else { "false" });
    } else {
        let setting = format!("auto_handoff = {on}");
        let line_ending = if input.contains("\r\n") { "\r\n" } else { "\n" };
        match input.as_bytes().get(span.start) {
            Some(b'[') => {
                let newline = input[span.end..]
                    .find('\n')
                    .context("empty defaults table")?;
                let end = span.end + newline + 1;
                updated.insert_str(end, &format!("{setting}{line_ending}"));
            }
            Some(b'{') => {
                updated.insert_str(span.start + 1, &format!(" {setting}, "));
            }
            _ => {
                let start = input[..span.start].rfind('\n').map_or(0, |at| at + 1);
                updated.insert_str(start, &format!("defaults.{setting}{line_ending}"));
            }
        }
    }
    toml::from_str::<Config>(&updated)?;
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_and_legacy_defaults_are_on_and_explicit_values_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path();
        let path = keep.join("bridge.toml");
        let check = |expected| {
            let settings = defaults(keep).unwrap();
            assert_eq!(settings.auto_handoff, expected);
            assert_eq!(settings.auto_handoff_margin_pct, 5.);
        };
        check(true);
        assert!(!path.exists());
        ensure_default(keep).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), TEMPLATE);
        check(true);

        for (input, expected) in [
            (TEMPLATE.replace("auto_handoff = true\n", ""), true),
            (TEMPLATE.to_owned(), true),
            (
                TEMPLATE.replace("auto_handoff = true", "auto_handoff = false"),
                false,
            ),
        ] {
            fs::write(&path, &input).unwrap();
            ensure_default(keep).unwrap();
            check(expected);
            assert_eq!(fs::read_to_string(&path).unwrap(), input);
        }
    }

    #[test]
    fn invalid_handoff_setting_is_not_reinterpreted_or_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path();
        let path = keep.join("bridge.toml");
        let bad = TEMPLATE.replace("auto_handoff = true", "auto_handoff = \"yes\"");
        fs::write(&path, &bad).unwrap();
        assert!(defaults(keep).is_err());
        assert!(set(keep, true).is_err());
        assert!(set(keep, false).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), bad);
    }

    #[test]
    fn adding_a_setting_preserves_the_owner_document() {
        let original_defaults =
            "[defaults]\ntimezone = \"Etc/UTC\"\nwatch_poll_secs = 30\nauto_handoff = true";
        for (before, after) in [
            (
                "[ \"defaults\" ] # options\n# timezone\ntimezone = \"Etc/UTC\"\nwatch_poll_secs = 30",
                "[ \"defaults\" ] # options\nauto_handoff = true\n# timezone\ntimezone = \"Etc/UTC\"\nwatch_poll_secs = 30",
            ),
            (
                "defaults = {timezone = \"Etc/UTC\", watch_poll_secs = 30} # options",
                "defaults = { auto_handoff = true, timezone = \"Etc/UTC\", watch_poll_secs = 30} # options",
            ),
            (
                "\"defaults\".timezone = \"Etc/UTC\" # timezone\ndefaults.watch_poll_secs = 30",
                "defaults.auto_handoff = true\n\"defaults\".timezone = \"Etc/UTC\" # timezone\ndefaults.watch_poll_secs = 30",
            ),
        ] {
            let input = TEMPLATE
                .replace(original_defaults, before)
                .replace('\n', "\r\n");
            let expected = TEMPLATE
                .replace(original_defaults, after)
                .replace('\n', "\r\n");
            assert_eq!(edit(&input, true).unwrap(), expected);
        }
    }
}
