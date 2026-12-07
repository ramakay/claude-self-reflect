//! The pane's act keys, bottom legend layout, and dreams-enable settings writer:
//! moved out of `pane.rs` (over the 2,000-line cap) to keep room there.

use serde_json::{json, Value};

use super::render::observation::ObsCard;
use super::render::text::*;

pub(super) fn fit_instrument_keys<'a>(
    mut keys: Vec<(&'a str, &'a str)>,
    open: super::render::instrument::Open,
    cols: usize,
) -> (Vec<(&'a str, &'a str)>, usize, usize, usize) {
    // Same left inset as the cards (1 cell); fit labels into cols-2. Keep q close.
    let home =
        !open.usage && !open.bridge && !open.changes && !open.threads && open.popup.is_none();
    let primary: Vec<_> = keys
        .iter()
        .filter(|(k, _)| matches!(*k, "v" | "g" | "e" | "q"))
        .collect();
    let packed = primary
        .iter()
        .map(|(k, label)| k.len() + 1 + label.len())
        .sum::<usize>()
        + primary.len().saturating_sub(1);
    let use_edges =
        home && ((cols >= packed && cols.saturating_sub(2) < packed) || (7..9).contains(&cols));
    let inset = usize::from(cols > 2 && !use_edges);
    let usable = cols.saturating_sub(inset.saturating_mul(2)).max(1);
    let width = |keys: &[(&str, &str)], gap: usize| {
        keys.iter()
            .map(|(key, label)| key.len() + usize::from(!label.is_empty()) + label.len())
            .sum::<usize>()
            + keys.len().saturating_sub(1) * gap
    };
    if open.popup.is_some() {
        // The popup's own keys come first: theme goes, then the labels shorten.
        if width(&keys, 1) > usable {
            keys.retain(|(k, _)| *k != "b");
        }
        // A Lost and found popup keeps "copy draft" whole and gives up the rest first.
        let lost = open.popup.is_some_and(|p| p.card == ObsCard::Lost);
        let handed = open
            .popup
            .is_some_and(|p| matches!(p.card, ObsCard::Handed | ObsCard::Bridge));
        let bridge_actions = open.popup.is_some_and(|p| p.card == ObsCard::Bridge)
            && keys.iter().any(|(key, _)| *key == "s");
        if bridge_actions {
            for optional in ["j/k", "c"] {
                if width(&keys, 1) <= usable {
                    break;
                }
                keys.retain(|(key, _)| *key != optional);
            }
        }
        let order: &[(&str, &str)] = if handed {
            &[("scroll", ""), ("close", ""), ("resume", "resume")]
        } else if lost {
            &[
                ("enter in Claude Code", "enter in Claude"),
                ("close", ""),
                ("next", ""),
                ("enter in Claude", "enter"),
                ("enter in Codex", "enter"),
                ("enter in agy", "enter"),
                ("copy draft", "copy"),
            ]
        } else {
            &[
                ("copy draft", "copy"),
                ("dismiss", "hide"),
                ("close", ""),
                ("next", ""),
            ]
        };
        for &(full, short) in order {
            if width(&keys, 1) <= usable {
                break;
            }
            if let Some((_, label)) = keys.iter_mut().find(|(_, label)| *label == full) {
                *label = short;
            }
        }
    }
    // "o details" is the optional key: it goes before the gap tightens or any label shortens.
    if width(&keys, 2) > usable {
        keys.retain(|(k, _)| *k != "o");
    }
    let mut gap = 2usize;
    if width(&keys, gap) > usable {
        gap = 1;
    }
    // Keep page names and actions readable. Leave lower-priority shortcuts off a
    // narrow bar; their keyboard actions still work.
    let optional: &[&str] = if !home && open.popup.is_some() {
        &["b"]
    } else if open.bridge {
        &["d", "b", "u", "j/k", "z"]
    } else if keys.iter().any(|(key, _)| *key == "e") {
        &["d", "i", "l", "t", "b", "z", "n", "v", "g", "e"]
    } else {
        &["d", "i", "l", "t", "b", "z", "v", "g"]
    };
    for key in optional {
        if width(&keys, gap) <= usable {
            break;
        }
        keys.retain(|(k, _)| k != key);
    }
    if width(&keys, gap) > usable {
        keys = if open.popup.is_some() {
            vec![("esc", "close")]
        } else {
            vec![("q", if usable >= 7 { "close" } else { "" })]
        };
    }
    (keys, inset, usable, gap)
}

/// The card and place an `observe:<card>:<index>` act names.
pub(crate) fn observe_key(key: &str) -> Option<(ObsCard, usize)> {
    let (card, index) = key.strip_prefix("observe:")?.split_once(':')?;
    let card = match card.parse::<usize>().ok()? {
        0 => ObsCard::Confusing,
        1 => ObsCard::ShouldBe,
        3 => ObsCard::Lost,
        4 => ObsCard::Handed,
        5 => ObsCard::Bridge,
        _ => ObsCard::More,
    };
    Some((card, index.parse().ok()?))
}

pub fn legend(
    view: &str,
    width: usize,
    reload: Option<u64>,
) -> (String, Vec<(usize, usize, String)>) {
    legend_parts(view, width, reload, Layout::default())
}

/// How the pane is laid out for the legend: on a phone, in column mode (a pane narrower than
/// `COLUMN_UNDER`), or zoomed to a phone's whole screen.
#[derive(Clone, Copy, Default)]
pub struct Layout {
    pub phone: bool,
    pub column: bool,
    pub zoomed: bool,
}

/// The bottom row and where each label sits on it: (text, [(first col, past last col, key)]).
/// On a phone the main page's keys start short, one word each, and f goes; zoomed, `z split`
/// gives the screen back to Claude. In column mode, the keys alone.
pub fn legend_parts(
    view: &str,
    width: usize,
    reload: Option<u64>,
    layout: Layout,
) -> (String, Vec<(usize, usize, String)>) {
    let Layout {
        phone,
        column,
        zoomed,
    } = layout;
    if column {
        let mut keys: Vec<&str> = match view {
            "main" => vec!["l", "s", "i", "q"],
            "summary" | "threads" => vec!["d", "j/k", "q"],
            _ => vec!["d", "q"],
        };
        while keys.len() > 1 && 1 + keys.join(" ").chars().count() > width {
            keys.remove(keys.len() - 2);
        }
        let mut at = 1;
        let spans = keys
            .iter()
            .map(|key| {
                let span = (at, at + len(key), (*key).to_owned());
                at += len(key) + 1;
                span
            })
            .collect();
        let shown = keys
            .iter()
            .map(|key| format!("{BOLD}{}{key}{OFF}", ink("you")))
            .collect::<Vec<_>>()
            .join(" ");
        return (format!(" {shown}"), spans);
    }
    let mut words: Vec<(String, String)> = if view == "main" && phone {
        let mut keys = vec![("l", "changes"), ("s", "summary"), ("i", "figure")];
        if zoomed {
            keys.push(("z", "split"));
        }
        keys.push(("q", "close"));
        keys
    } else if view == "main" {
        vec![
            ("l", "changes since your sessions"),
            ("s", "compaction summary"),
            ("f", "every lost thread"),
            ("i", "figure"),
            ("q", "close"),
        ]
    } else if matches!(view, "summary" | "threads") {
        vec![("d", "back"), ("j/k", "scroll"), ("q", "close")]
    } else {
        vec![("d", "back"), ("q", "close")]
    }
    .into_iter()
    .map(|(a, b)| (a.into(), b.into()))
    .collect();
    if let Some(seconds) = reload.filter(|_| view == "main") {
        let s = format!("↻ {seconds}s");
        let s = format!("{s}{}", " ".repeat(5_usize.saturating_sub(len(&s))));
        let n = words.len() - 1;
        words.insert(n, ("r".into(), s));
    }
    let wide = |words: &[(String, String)], gap: usize, marks: &str| {
        len(marks)
            + words
                .iter()
                .map(|(k, w)| len(k) + len(w) + 1 + gap)
                .sum::<usize>()
            - gap
            + 1
    };
    let mut marks = if matches!(view, "main" | "summary" | "threads") {
        ""
    } else {
        "~ changed  - removed  + back   "
    }
    .to_owned();
    if view == "main" && !phone {
        for (i, label) in [
            (0, "changes since your"),
            (0, "changes since"),
            (0, "changes"),
            (1, "summary"),
            (2, "thread"),
            (3, "figure"),
        ] {
            if wide(&words, 2, &marks) <= width {
                break;
            }
            words[i].1 = label.into();
        }
    }
    let sep = if if view == "main" {
        wide(&words, 3, &marks) <= width
    } else {
        len(&marks)
            + words
                .iter()
                .map(|(k, w)| len(k) + len(w) + 4)
                .sum::<usize>()
            <= width
    } {
        "   "
    } else {
        "  "
    };
    let total = |words: &[(String, String)], marks: &str| {
        1 + len(marks)
            + words
                .iter()
                .map(|(k, w)| len(k) + 1 + len(w))
                .sum::<usize>()
            + len(sep) * words.len().saturating_sub(1)
    };
    if total(&words, &marks) > width {
        marks.clear();
    }
    while words.len() > 1 && total(&words, &marks) > width {
        let i = ["f", "s", "i", "r", "j/k"]
            .iter()
            .find_map(|name| {
                words
                    .iter()
                    .enumerate()
                    .find(|(i, (key, _))| key == name && *i > 0 && *i < words.len() - 1)
                    .map(|(i, _)| i)
            })
            .unwrap_or(words.len() - 2);
        words.remove(i);
    }
    if total(&words, &marks) > width {
        let (key, said) = words[0].clone();
        words = vec![(
            key.clone(),
            fit(&said, width.saturating_sub(len(&key) + 2).max(1)),
        )];
    }
    let shown = words
        .iter()
        .map(|(key, said)| format!("{BOLD}{}{key}{OFF}{} {said}{OFF}", ink("you"), ink("faint")))
        .collect::<Vec<_>>()
        .join(sep);
    let mut at = 1 + len(&marks);
    let spans = words
        .iter()
        .map(|(key, said)| {
            let start = at;
            let end = at + len(key) + 1 + len(said);
            at = end + len(sep);
            (start, end, key.clone())
        })
        .collect();
    (format!(" {}{marks}{OFF}{shown}", ink("faint")), spans)
}

/// Validate and atomically write `dreams: true` under every csr-companion pluginConfigs entry
/// that is currently false, preserving unrelated fields and the original file mode.
pub(crate) fn enable_dreams_in_home(home: &std::path::Path) -> Result<(), String> {
    let path = home.join(".claude/settings.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(err) => {
            return Err(format!("Couldn't turn dreams on here: {err}"));
        }
    };
    let prior_mode = std::fs::metadata(&path).ok().map(|m| m.permissions());
    let mut settings: Value = match serde_json::from_str(&raw) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(_) => {
            return Err("Couldn't turn dreams on here. settings.json is not a JSON object.".into());
        }
        Err(_) => {
            return Err("Couldn't turn dreams on here. settings.json is malformed.".into());
        }
    };
    let root = settings.as_object_mut().unwrap();
    match root.get("pluginConfigs") {
        None => {
            root.insert("pluginConfigs".into(), json!({}));
        }
        Some(Value::Object(_)) => {}
        Some(_) => {
            return Err(
                "Couldn't turn dreams on here. pluginConfigs must be a JSON object.".into(),
            );
        }
    }
    let plugins = root
        .get_mut("pluginConfigs")
        .unwrap()
        .as_object_mut()
        .unwrap();
    let keys: Vec<String> = plugins
        .keys()
        .filter(|k| k.split('@').next() == Some("csr-companion"))
        .cloned()
        .collect();
    if keys.is_empty() {
        plugins.insert(
            "csr-companion@local".into(),
            json!({"options": {"dreams": true}}),
        );
    } else {
        for plugin_key in keys {
            match plugins.get(&plugin_key) {
                Some(Value::Object(_)) => {}
                Some(_) => {
                    return Err(format!(
                        "Couldn't turn dreams on here. {plugin_key} must be a JSON object."
                    ));
                }
                None => continue,
            }
            let entry = plugins
                .get_mut(&plugin_key)
                .unwrap()
                .as_object_mut()
                .unwrap();
            match entry.get("options") {
                None => {
                    entry.insert("options".into(), json!({}));
                }
                Some(Value::Object(_)) => {}
                Some(_) => {
                    return Err(
                        "Couldn't turn dreams on here. options must be a JSON object.".into(),
                    );
                }
            }
            let options = entry.get_mut("options").unwrap().as_object_mut().unwrap();
            if options.get("dreams") == Some(&json!(false)) {
                options.insert("dreams".into(), json!(true));
            }
        }
    }
    let parent = path.parent().ok_or_else(|| {
        "Couldn't turn dreams on here: settings path has no directory".to_string()
    })?;
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("Couldn't turn dreams on here: {err}"))?;
    let body = serde_json::to_string_pretty(&settings)
        .map_err(|err| format!("Couldn't turn dreams on here: {err}"))?;
    let mut n = 0u32;
    let tmp = loop {
        let candidate = parent.join(format!("settings.{}.{n}.tmp", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                use std::io::Write;
                if let Err(err) = file
                    .write_all(body.as_bytes())
                    .and_then(|_| file.sync_all())
                {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(format!("Couldn't turn dreams on here: {err}"));
                }
                break candidate;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                n = n.saturating_add(1);
                if n > 10_000 {
                    return Err("Couldn't turn dreams on here: temp file collision".into());
                }
            }
            Err(err) => {
                return Err(format!("Couldn't turn dreams on here: {err}"));
            }
        }
    };
    if let Some(mode) = prior_mode {
        let _ = std::fs::set_permissions(&tmp, mode);
    }
    std::fs::rename(&tmp, &path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't turn dreams on here: {err}")
    })?;
    Ok(())
}
