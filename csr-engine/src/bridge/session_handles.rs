//! Resolve Claude's display handle and keep the live SendMessage address on the same snapshot.
use super::{
    claude_entries, claude_transcript_titles_inner, clean_name, dream_session_name, fallback_name,
    home_of, ClaudeEntry, ClaudeNameSource, TeamMember, Titles,
};
use crate::bridge::{item::Provider, lead::report::clean_value, scope};
use crate::companion::{paths::valid_id, store};
use std::path::{Path, PathBuf};

const USER: i64 = 2;
const DERIVED: i64 = 1;
type Pin = (i64, i64, String);
type Name = (String, &'static str);

#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeHandle {
    pub(crate) roster: Name,
    pub(crate) masthead: String,
    pub(crate) derived_address: bool,
    /// The conversation's title: a person's name for it, else Claude Code's own title. `None`
    /// when all there is is a short name made from the folder (`csr-engine-50`).
    pub(crate) title: Option<String>,
}

pub(super) fn registry(home: &Path) -> Vec<ClaudeEntry> {
    claude_entries(home)
        .into_iter()
        .map(|(_, _, e)| e)
        .collect()
}

struct Snapshot<'a> {
    entries: Vec<(&'a str, ClaudeNameSource)>,
    rename: Option<String>,
    ai_title: Option<String>,
    dream: Option<String>,
    fallback: String,
}

impl<'a> Snapshot<'a> {
    fn new(entries: &'a [ClaudeEntry], session: &str) -> Self {
        Self {
            entries: entries
                .iter()
                .flatten()
                .filter(|(sid, _, _)| sid == session)
                .map(|(_, name, source)| (name.as_str(), *source))
                .collect(),
            rename: None,
            ai_title: None,
            dream: None,
            fallback: fallback_name(Provider::Claude, session),
        }
    }

    fn release_name(&self) -> Name {
        super::release_claude_name(
            self.entries.first().map(|(name, _)| (*name).to_owned()),
            Titles {
                rename: self.rename.as_deref(),
                ai_title: self.ai_title.as_deref(),
            },
        )
        .or_else(|| self.dream.clone().map(|name| (name, "dream")))
        .unwrap_or_else(|| (self.fallback.clone(), "fallback"))
    }

    fn observation(&self) -> Option<(i64, i64, &str)> {
        self.entries
            .iter()
            .filter_map(|&(name, source)| match source {
                ClaudeNameSource::User(Some(rev)) => Some((USER, rev, name)),
                ClaudeNameSource::Derived(Some(rev)) => Some((DERIVED, rev, name)),
                _ => None,
            })
            .max_by_key(|&(rank, rev, _)| (rank, rev))
    }
}

fn resolve(snapshot: &Snapshot<'_>, pin: Option<&Pin>) -> ClaudeHandle {
    let live = |user| {
        snapshot
            .entries
            .iter()
            .filter_map(|&(name, source)| match source {
                ClaudeNameSource::User(rev) if user => Some((rev, name)),
                ClaudeNameSource::Derived(rev) if !user => Some((rev, name)),
                _ => None,
            })
            .max_by_key(|&(rev, _)| rev)
    };
    let ranked = if let Some((_, name)) = live(true) {
        Some((name.to_owned(), "registry"))
    } else if let Some((USER, _, name)) = pin {
        Some((name.clone(), "pinned"))
    } else if let Some(name) = &snapshot.rename {
        Some((name.clone(), "rename"))
    } else {
        let derived = live(false);
        match (pin, derived) {
            (Some((DERIVED, rev, name)), _) if derived.is_none_or(|(v, _)| v < Some(*rev)) => {
                Some((name.clone(), "pinned"))
            }
            (_, Some((_, name))) => Some((name.to_owned(), "registry")),
            _ => None,
        }
    };
    let roster = ranked.clone().unwrap_or_else(|| snapshot.release_name());
    let masthead = ranked.map_or_else(|| snapshot.fallback.clone(), |(name, _)| name);
    let own = (snapshot.entries.iter())
        .find(|(_, source)| matches!(source, ClaudeNameSource::Auto | ClaudeNameSource::Other));
    let title = (live(true).map(|(_, name)| name.to_owned()))
        .or_else(|| pin.filter(|(rank, ..)| *rank == USER).map(|p| p.2.clone()))
        .or_else(|| snapshot.rename.clone())
        .or_else(|| own.map(|(name, _)| (*name).to_owned()))
        .or_else(|| snapshot.ai_title.clone());
    ClaudeHandle {
        title,
        roster,
        masthead,
        derived_address: matches!(
            snapshot.entries.first(),
            Some((_, ClaudeNameSource::Derived(_)))
        ),
    }
}

fn enabled(keep: &Path, session: &str) -> bool {
    valid_id(session) && scope::is_provider_enabled(keep, Provider::Claude)
}

fn capture(keep: &Path, session: &str, snapshot: &Snapshot<'_>, pin: Option<&Pin>) {
    let Some((rank, rev, name)) = snapshot.observation() else {
        return;
    };
    if pin.is_some_and(|(r, v, n)| {
        (*r, *v) > (rank, rev) || (*r, *v, n.as_str()) == (rank, rev, name)
    }) || crate::redact::redact_private(name) != name
    {
        return;
    }
    if let Some(name) = clean_value(name) {
        let _ = store::write_session_handle(keep, session, rank, rev, &name);
    }
}

pub(crate) fn capture_claude_handle(keep: &Path, session: &str) {
    if enabled(keep, session) {
        let registry = registry(&home_of(keep));
        capture_registry(keep, session, &registry);
    }
}

fn capture_registry(keep: &Path, session: &str, registry: &[ClaudeEntry]) -> Option<Pin> {
    let pin = store::read_session_handle(keep, session).ok().flatten();
    let snapshot = Snapshot::new(registry, session);
    capture(keep, session, &snapshot, pin.as_ref());
    pin
}

pub(super) fn names(
    keep: &Path,
    registry: &[ClaudeEntry],
    session: &str,
    titles: Titles<'_>,
    walk: bool,
    observe: bool,
) -> (Name, ClaudeHandle) {
    let mut snapshot = Snapshot::new(registry, session);
    let consent = enabled(keep, session);
    let pin = consent
        .then(|| store::read_session_handle(keep, session).ok().flatten())
        .flatten();
    let result = display_names(
        keep,
        session,
        &mut snapshot,
        pin.as_ref(),
        titles,
        walk,
        None,
    );
    if observe && consent {
        capture(keep, session, &snapshot, pin.as_ref());
    }
    result
}

fn display_names(
    keep: &Path,
    session: &str,
    snapshot: &mut Snapshot<'_>,
    pin: Option<&Pin>,
    titles: Titles<'_>,
    walk: bool,
    prompt_path: Option<&Path>,
) -> (Name, ClaudeHandle) {
    snapshot.rename = titles.rename.and_then(clean_name);
    snapshot.ai_title = titles.ai_title.and_then(clean_name);
    let has_user = matches!(pin, Some((USER, _, _)))
        || snapshot
            .entries
            .iter()
            .any(|(_, source)| matches!(source, ClaudeNameSource::User(_)));
    if !has_user {
        if let Some(path) = prompt_path {
            snapshot.rename = super::prompt_transcript_rename(keep, path, session);
        }
    }
    if snapshot.rename.is_none()
        && (!has_user || (snapshot.entries.is_empty() && snapshot.ai_title.is_none()))
    {
        let (rename, ai_title) = claude_transcript_titles_inner(keep, session, walk);
        snapshot.rename = rename;
        snapshot.ai_title = snapshot.ai_title.take().or(ai_title);
    }
    snapshot.dream = dream_session_name(&home_of(keep), session);
    (snapshot.release_name(), resolve(snapshot, pin))
}

struct PromptSession {
    sid: String,
    pin: Option<Pin>,
    transcript: Option<PathBuf>,
}

/// All readers in one roster or prompt share the registry enumeration. A session's
/// titles, pin and resolved names are collected at its first lookup in that call.
pub(crate) struct NameLookup<'a> {
    pub(crate) keep: &'a Path,
    walk: bool,
    observe: bool,
    prompt: Option<PromptSession>,
    entries: std::cell::OnceCell<Vec<ClaudeEntry>>,
    sessions: std::cell::RefCell<std::collections::HashMap<String, (Name, ClaudeHandle)>>,
}

impl<'a> NameLookup<'a> {
    pub(crate) fn new(keep: &'a Path) -> Self {
        Self {
            keep,
            entries: Default::default(),
            sessions: Default::default(),
            walk: false,
            observe: true,
            prompt: None,
        }
    }

    pub(crate) fn with_transcripts(keep: &'a Path, observe: bool) -> Self {
        Self {
            walk: true,
            observe,
            ..Self::new(keep)
        }
    }

    pub(crate) fn capture_prompt(&mut self, sid: &str, transcript: Option<&str>) {
        if enabled(self.keep, sid) {
            let entries = self.entries.get_or_init(|| registry(&home_of(self.keep)));
            self.prompt = Some(PromptSession {
                sid: sid.to_owned(),
                pin: capture_registry(self.keep, sid, entries),
                transcript: transcript.map(PathBuf::from),
            });
        }
    }

    pub(crate) fn claude(&self, session: &str, titles: Titles<'_>) -> (Name, ClaudeHandle) {
        self.sessions
            .borrow_mut()
            .entry(session.into())
            .or_insert_with(|| {
                let entries = self.entries.get_or_init(|| registry(&home_of(self.keep)));
                if let Some(prompt) = self.prompt.as_ref().filter(|p| p.sid == session) {
                    return display_names(
                        self.keep,
                        session,
                        &mut Snapshot::new(entries, session),
                        prompt.pin.as_ref(),
                        titles,
                        false,
                        prompt.transcript.as_deref(),
                    );
                }
                names(self.keep, entries, session, titles, self.walk, self.observe)
            })
            .clone()
    }
}

pub(crate) fn apply_to_roster(members: &mut [TeamMember]) {
    for member in members {
        if let Some(handle) = &member.claude_handle {
            if member.name_source != "run_label" || handle.roster.1 != "fallback" {
                member.name.clone_from(&handle.roster.0);
                member.name_source = handle.roster.1.into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClaudeNameSource::{Auto, Derived, Other, User};

    #[test]
    fn resolver_ranks_and_release_fallbacks() {
        let user = (USER, 20, "Bravo".into());
        let native = (DERIVED, 10, "Native".into());
        for (entries, pin, rename, ai, dream, roster, masthead) in [
            (
                vec![("Alpha", User(Some(2)))],
                Some(&user),
                Some("Old"),
                None,
                None,
                "Alpha",
                "Alpha",
            ),
            (
                vec![],
                Some(&user),
                Some("Alpha"),
                None,
                None,
                "Bravo",
                "Bravo",
            ),
            (
                vec![("Other", Derived(Some(2)))],
                Some(&native),
                Some("Rename"),
                None,
                None,
                "Rename",
                "Rename",
            ),
            (
                vec![("Stale", Derived(Some(2)))],
                Some(&native),
                None,
                None,
                None,
                "Native",
                "Native",
            ),
            (
                vec![("New", Derived(Some(11)))],
                Some(&native),
                None,
                None,
                None,
                "New",
                "New",
            ),
            (
                vec![("Legacy", Other), ("Native", Derived(None))],
                None,
                None,
                None,
                None,
                "Native",
                "Native",
            ),
            (
                vec![("Roadmap", Auto), ("Legacy", Other)],
                None,
                None,
                None,
                None,
                "Roadmap",
                "claude-8769",
            ),
            (
                vec![("Legacy", Other), ("Roadmap", Auto)],
                None,
                None,
                None,
                None,
                "Legacy",
                "claude-8769",
            ),
            (
                vec![],
                None,
                None,
                Some("Title"),
                Some("Lantern"),
                "Title",
                "claude-8769",
            ),
            (
                vec![],
                None,
                None,
                None,
                Some("Lantern"),
                "Lantern",
                "claude-8769",
            ),
            (vec![], None, None, None, None, "claude-8769", "claude-8769"),
        ] {
            let snapshot = Snapshot {
                entries,
                rename: rename.map(String::from),
                ai_title: ai.map(String::from),
                dream: dream.map(String::from),
                fallback: "claude-8769".into(),
            };
            let resolved = resolve(&snapshot, pin);
            assert_eq!(
                (resolved.roster.0.as_str(), resolved.masthead.as_str()),
                (roster, masthead)
            );
        }
    }

    #[test]
    fn the_title_is_the_conversation_s_own_and_never_its_short_name() {
        let user = (USER, 20, "Bravo".into());
        let native = (DERIVED, 10, "harbour-50".into());
        let (auto, mine) = (vec![("Auto", Auto)], vec![("Mine", User(None))]);
        let short = vec![("h-50", Derived(None))];
        for (entries, pin, rename, ai, title) in [
            // The short name of its first minutes stays pinned as its address.
            (&auto, Some(&native), None, None, Some("Auto")),
            (&mine, Some(&user), None, None, Some("Mine")),
            (&auto, Some(&user), None, None, Some("Bravo")),
            (&auto, None, Some("Said"), None, Some("Said")),
            (&short, None, None, Some("AI"), Some("AI")),
            (&short, Some(&native), None, None, None),
            (&vec![], None, None, None, None),
        ] {
            let entries = entries.clone();
            let snapshot = Snapshot {
                entries,
                rename: rename.map(String::from),
                ai_title: ai.map(String::from),
                dream: Some("Lantern".into()),
                fallback: "claude-8769".into(),
            };
            assert_eq!(resolve(&snapshot, pin).title.as_deref(), title);
        }
    }

    #[test]
    fn roster_keeps_the_native_entry_it_read_before_auto_replaced_it() {
        let home = tempfile::tempdir().unwrap();
        let keep = home.path().join(".claude-self-reflect/csr-companion");
        scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        let sid = "8769772b-0000-4000-8000-000000000001";
        let viewer = super::super::Viewer {
            session: sid,
            ..Default::default()
        };
        let dir = home.path().join(".claude/sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name, source| {
            std::fs::write(dir.join("1001.json"), serde_json::json!({"sessionId": sid, "name": name, "nameSource":source, "nameSince":10}).to_string()).unwrap()
        };
        write("Native", "derived");
        let db =
            crate::bridge::store::BridgeStore::open(&crate::bridge::store::default_path(&keep))
                .unwrap();
        let roster = || super::super::roster(&keep, &db, "room", viewer, 1.).unwrap();
        let mut members = roster();
        write("Automatic title", "auto");
        apply_to_roster(&mut members);
        assert_eq!(members[0].name, "Native");
        assert_eq!(members[0].send_name.as_deref(), Some("Native"));
        let mut next = roster();
        apply_to_roster(&mut next);
        assert_eq!(next[0].name, "Native");
        assert_eq!(next[0].send_name.as_deref(), Some("Automatic title"));
    }
}
