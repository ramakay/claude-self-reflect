//! What a person is told about the models message search downloads, before and
//! while it does.

use std::path::Path;
use std::time::Duration;

use super::{language, models, PartSettings};

/// A file being downloaded that has not grown for this long belongs to a
/// download that ended. One that stalls ends sooner (see `models`).
const STALLED: Duration = Duration::from_secs(90);

/// The line, for the megabytes a store on this machine may need: with its own
/// model, or with each of the two while none is chosen. `None` when nothing is
/// left to fetch.
fn line_for(megabytes: &[u64]) -> Option<String> {
    let least = *megabytes.first()?;
    let most = *megabytes.iter().max()?;
    if most == 0 {
        return None;
    }
    let size = |mb: u64| {
        let tenths = (mb + 50) / 100;
        format!("{}.{} GB", tenths / 10, tenths % 10)
    };
    let sizes = if least == most {
        format!("about {}", size(most))
    } else if least == 0 {
        format!("up to about {}", size(most))
    } else {
        format!(
            "about {} ({} if your prompts are not in English)",
            size(least),
            size(most)
        )
    };
    Some(format!(
        "Message search downloads {sizes} of models from Hugging Face. \
         Set CSR_MESSAGE_PARTS=0 to turn it off and download nothing for it."
    ))
}

/// The megabytes of models `settings` still lack on this machine.
fn to_fetch(settings: &PartSettings) -> u64 {
    models::describe(settings)["to_fetch_mb"]
        .as_u64()
        .unwrap_or(0)
}

/// [`download_line`] with the switch and the model files given.
fn line_of(on: bool, data_dir: &Path, lacking: impl Fn(&PartSettings) -> u64) -> Option<String> {
    if !on {
        return None;
    }
    let settings = PartSettings::for_questions(data_dir).ok()?;
    if settings.embedder != language::AUTO {
        return line_for(&[lacking(&settings)]);
    }
    let with = |embedder: &str| {
        lacking(&PartSettings {
            embedder: embedder.to_owned(),
            ..settings.clone()
        })
    };
    line_for(&[with(language::ENGLISH), with(language::MANY)])
}

/// The line for the store under `data_dir`, if message search is on and some
/// of its models are not on this machine yet.
pub fn download_line(data_dir: &Path) -> Option<String> {
    line_of(super::enabled(), data_dir, to_fetch)
}

/// Print [`download_line`], for setup.
pub fn say_download(data_dir: &Path) {
    if let Some(line) = download_line(data_dir) {
        eprintln!("      {line}");
    }
}

/// Whether a file in a model's folder under `root` is being downloaded. A
/// download grows a `.tmp` file there and renames it when it is whole.
fn downloading(root: &Path) -> bool {
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries(root)
        .flat_map(|model| entries(&model.path()))
        .filter(|file| file.file_name().to_string_lossy().starts_with(".tmp"))
        .filter_map(|file| file.metadata().ok()?.modified().ok())
        // A time ahead of the clock counts as now.
        .any(|changed| changed.elapsed().unwrap_or_default() < STALLED)
}

/// [`download_line`] while a download runs, in this process or another.
pub fn running_line(data_dir: &Path) -> Option<String> {
    let line = download_line(data_dir)?;
    let settings = PartSettings::for_questions(data_dir).ok()?;
    let folder = models::describe(&settings)["folder"].as_str()?.to_owned();
    downloading(Path::new(&folder)).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new store, whose embedding model is not chosen yet.
    fn lacking(settings: &PartSettings) -> u64 {
        if settings.embedder == language::MANY {
            1_089
        } else {
            736
        }
    }

    #[test]
    fn missing_files_are_told_with_their_size_and_the_switch() {
        let dir = tempfile::tempdir().unwrap();
        let line = line_of(true, dir.path(), lacking).unwrap();
        assert!(
            line.contains("about 0.7 GB (1.1 GB if your prompts are not in English)"),
            "{line}"
        );
        assert!(line.contains("CSR_MESSAGE_PARTS=0"), "{line}");
        let one = line_for(&[736]).unwrap();
        assert!(one.contains("downloads about 0.7 GB of models"), "{one}");
        let some = line_for(&[0, 491]).unwrap();
        assert!(some.contains("up to about 0.5 GB"), "{some}");
    }

    #[test]
    fn nothing_is_said_when_the_files_are_here() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(line_of(true, dir.path(), |_| 0), None);
    }

    #[test]
    fn nothing_is_said_with_the_search_off() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(line_of(false, dir.path(), lacking), None);
    }

    #[test]
    fn a_download_is_seen_by_the_file_it_grows() {
        let root = tempfile::tempdir().unwrap();
        let model = root.path().join("a-model");
        std::fs::create_dir(&model).unwrap();
        std::fs::write(model.join("model.onnx"), b"whole").unwrap();
        assert!(!downloading(root.path()));
        let part = model.join(".tmpA1b2C3");
        std::fs::write(&part, b"half").unwrap();
        assert!(downloading(root.path()));
        // One that stopped growing long ago was left behind.
        let old = std::time::SystemTime::now() - STALLED * 2;
        let file = std::fs::File::options().write(true).open(&part).unwrap();
        file.set_modified(old).unwrap();
        assert!(!downloading(root.path()));
        assert!(!downloading(&root.path().join("not-there")));
    }
}
