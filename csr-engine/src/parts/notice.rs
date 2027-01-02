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
