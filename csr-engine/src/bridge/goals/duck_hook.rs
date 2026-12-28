//! The prompt hook's half of Duck Auto, for sessions outside herdr.
//!
//! Two things go with a prompt here, each with one line that the person reads beside it
//! (`systemMessage` of the hook's answer), which says how to turn it off:
//! - A dream that the panel counted down for and handed over.
//! - Where no panel can count, one fresh dream of this session. There is no countdown, so every
//!   other rule of [`super`] holds, and the line is the condition: a host that was not seen to
//!   show it gets no dream this way. Someone who was never told that Auto is on is told first,
//!   and nothing is sent with that prompt.
//!
//! Two steps, because Claude Code reads one JSON object or plain text, never both: the hook's
//! recall must stand in the same object. [`Prompt::plan`] looks and changes nothing. Once the
//! recall is there, [`Carrier::load`] claims the dream, and what it returns is written at once.
//! Every way out before that leaves the plain recall and the dream as they were.
//!
//! Inside herdr nothing of this runs: there a dream has its countdown or waits.
use super::*;
use crate::bridge::{codex, pane_binding};
use crate::companion::{dreams, duck_window, paths::Paths};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// How a dream's item begins, so that a text with one is known without the store.
pub(super) const MARK: &str = "Not the person's words.";
/// The most characters of the question in the line.
const SHOWN: usize = 110;
/// Instead of a dream, the first time.
pub(crate) const FIRST: &str = "Self-Reflect: from now on a new dream goes to your agent with a \
message of yours. Turn this off: csr-engine setup --dreams-to-agent off";
/// Claude Code keeps 10,000 characters of a hook's `additionalContext`, counted as JavaScript
/// does, and only a preview of anything longer.
const CONTEXT: usize = 10_000;

/// The one line that goes with a dream. Outside herdr it is all the person sees of it, so it
/// names the question.
fn sent_line(question: &str) -> String {
    format!(
        "Self-Reflect sent your agent a dream: \"{}\" Turn this off: csr-engine setup \
         --dreams-to-agent off",
        shown(question)
    )
}

/// Untrusted words in one line of the person's terminal: nothing that steers it, and cut at a
/// word.
fn shown(question: &str) -> String {
    let steers = |c: char| {
        matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let clean: String = question
        .chars()
        .filter(|c| !steers(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut line = String::new();
    let mut left = SHOWN;
    for word in clean.split_whitespace() {
        let long = word.chars().count() + usize::from(!line.is_empty());
        if long > left {
            if line.is_empty() {
                line.extend(word.chars().take(SHOWN));
            }
            line.push('…');
            break;
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        left -= long;
    }
    line
}

/// Whether a process of herdr's own windows asks.
pub(crate) fn in_herdr(herdr: &dyn Herdr) -> bool {
    [
        "HERDR_PANE_ID",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
        "HERDR_SOCKET_PATH",
    ]
    .iter()
    .any(|name| herdr.env(name).is_some())
}

/// The prompt that is being sent, by a person, in an enrolled session.
#[derive(Clone)]
pub(crate) struct Prompt {
    pub keep: PathBuf,
    pub room: String,
    pub session: String,
    pub provider: Provider,
    /// The agent's process, when the hook found it.
    pub agent: Option<u32>,
    /// The turn it opens. Two hooks of one prompt name the same one.
    pub turn: String,
    pub transcript: Option<PathBuf>,
    pub now: f64,
}

/// What goes with this prompt.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Plan {
    /// This item waits in the inbox since the panel's countdown.
    Waiting(String),
    /// This dream, by the hook alone.
    Dream(Dream),
    /// Only the line that says that it will.
    First,
}

/// What to write, all of it in one answer of the hook.
#[derive(Debug, PartialEq)]
pub(crate) struct Load {
    /// The bridge's block. Empty with [`Plan::First`].
    pub block: String,
    pub line: String,
    ids: Vec<String>,
}

impl Prompt {
    /// The session as the dream log and the panel write it.
    fn sid(&self) -> String {
        match self.provider {
            Provider::Codex => format!("codex:{}", self.session),
            Provider::Agy => format!("agy:{}", self.session),
            _ => self.session.clone(),
        }
    }

    fn paths(&self) -> Paths {
        Paths {
            keep: self.keep.clone(),
            ..Paths::from_env()
        }
    }

    fn with_look<T>(
        &self,
        db: &BridgeStore,
        act: impl FnOnce(&Look) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let (paths, sid, now) = (self.paths(), self.sid(), self.now);
        act(&Look {
            keep: &self.keep,
            db,
            room: &self.room,
            session: &self.session,
            herdr: &delivery::LIVE,
            now,
            by_now: &store::now_secs,
            sent: &|dream, state| {
                let repo = duck_window::repo_of(&paths, dream);
                let row = json!({"kind": "duck", "id": dream, "state": state,
                    "session": sid, "repo": repo, "at": now});
                let _ = dreams::keep(&paths, &row);
            },
        })
    }

    /// Before anything is given: a dream that waits goes back when Auto was turned off since, and
    /// one that went, or is too old, is over. A hook that ran out of time after its answer left
    /// that word to this one. The dreams of the last hour that are still open, the newest first.
    /// Where this session had none, only the end of the log is read, and no row of the store.
    pub(crate) fn tidy(&self, db: &BridgeStore, submitted: Option<&str>) -> Vec<Value> {
        let mut dreams = duck_window::recent_dreams(&self.paths(), &self.sid(), self.now);
        if dreams.is_empty() {
            return dreams;
        }
        if let Ok(Some(waits)) = handed(db, &self.room, &self.session) {
            if waits.item.is_empty() {
                if let Some(text) = submitted {
                    let confirmed = text
                        .contains("Self-Reflect's dreamer asked this while you worked, quoted:")
                        && text.contains("Its reasoning:")
                        && crate::companion::send::strip_forwards(text) != text;
                    let _ = self.with_look(db, |at| observe_draft(at, &waits, confirmed));
                }
                dreams.retain(duck_window::is_open);
                return dreams;
            }
            let on = || mode(&self.keep, &self.room, &self.session, self.provider);
            if !waits.by_hand && matches!(on(), Mode::Off(_)) {
                let (room, session) = (&self.room, &self.session);
                let _ = cancel_at(&self.keep, db, room, session, &waits.dream, self.now);
            }
            let _ = self.with_look(db, settle);
        }
        dreams.retain(duck_window::is_open);
        dreams
    }

    /// What goes with this prompt, if anything. `push`: what the inbox gives now, its text and
    /// its items. `open`: what [`Self::tidy`] found. `line`: whether this host was seen to show
    /// the hook's line. Changes nothing.
    pub(crate) fn plan(
        &self,
        db: &BridgeStore,
        push: Option<&(String, Vec<String>)>,
        mut open: Vec<Value>,
        herdr: &dyn Herdr,
        line: bool,
    ) -> Option<Plan> {
        if let Some((block, ids)) = push {
            if !block.contains(MARK) {
                return None;
            }
            // The item says it itself: a store that was busy may have kept no row of ours.
            return ids
                .iter()
                .find(|id| needs_line(db, id))
                .map(|id| Plan::Waiting(id.clone()));
        }
        if open.is_empty() || !line || in_herdr(herdr) {
            return None;
        }
        let paths = self.paths();
        let sid = self.sid();
        open.retain(|d| {
            matches!(
                came_to(db, &self.room, &self.session, string(&d["id"])),
                Ok(None)
            )
        });
        let card = open.first()?;
        if self.herdr_may_hold(db, herdr) || duck_window::panel_counts(&paths, &sid) {
            return None;
        }
        let Mode::Auto { untold } = mode(&self.keep, &self.room, &self.session, self.provider)
        else {
            return None;
        };
        if std::env::var_os("CSR_NO_DREAMING").is_some() || !dreams::dreams_on(&paths) {
            return None;
        }
        self.free(db, self.window(&paths)).ok().flatten()?;
        let until = Instant::now() + Duration::from_millis(100);
        let home = scope::resolve_room_in(&self.keep, Path::new(string(&card["repo"])), until);
        if home.is_none_or(|(room, _)| room != self.room) {
            return None;
        }
        Some(if untold {
            Plan::First
        } else {
            Plan::Dream(dream_of(card))
        })
    }

    /// Codex may run its hooks in a server of its own, which has no window's environment.
    fn herdr_may_hold(&self, db: &BridgeStore, herdr: &dyn Herdr) -> bool {
        if self.provider != Provider::Codex {
            return false;
        }
        if pane_binding::get(db, &self.session).map_or(true, |bound| bound.is_some()) {
            return true;
        }
        let apart = self.agent.is_none_or(codex::host::shared_host);
        apart && duck_ready::may_hold(herdr, &self.session, self.provider)
    }

    /// What the files say of the agent's window.
    fn window(&self, paths: &Paths) -> Window {
        let said = self.transcript.as_deref().and_then(duck_window::last_words);
        Window {
            // Words nobody can read may be a question.
            question: said.is_none_or(|said| duck_window::asks(&said)),
            compact: duck_window::compacts(paths, &self.sid(), self.now),
            unseen: false,
        }
    }

    /// The rules that hold with and without a panel. Some: a dream may go now, to this peer.
    fn free(&self, db: &BridgeStore, window: Window) -> anyhow::Result<Option<SessionRecord>> {
        let (room, session, now) = (&*self.room, &*self.session, self.now);
        let Some(peer) = delivery::target(&self.keep, db, room, session, now) else {
            return Ok(None);
        };
        let free = held_back(db, room, session, window, now)?.is_none()
            && handed(db, room, session)?.is_none();
        Ok(free.then_some(peer))
    }

    /// Put the dream in the inbox: the one claim that the panel's countdown needs too. The
    /// item's id, or None when anything else had it first.
    fn hand_over(&self, db: &BridgeStore, dream: &Dream) -> anyhow::Result<Option<String>> {
        let (room, session, now) = (&*self.room, &*self.session, self.now);
        let turn = key(session, "turn");
        let was = delivery::read(db, room, &turn)?;
        let row: Row = serde_json::from_str(&was).unwrap_or_default();
        let since = now - row.beat;
        // A panel that looks at it now, or did a moment ago, has it.
        let theirs = match row.state.as_str() {
            "sending" => since < 10.,
            "counting" | "counted" => since <= UNSEEN,
            _ => false,
        };
        if theirs {
            return Ok(None);
        }
        let taken = serde_json::to_string(&Row {
            dream: digest(&dream.id),
            state: "sending".into(),
            until: now,
            beat: now,
            who: "the prompt hook".into(),
        })?;
        if !swap(db, room, &turn, &was, &taken)? {
            return Ok(None);
        }
        // From here on no panel begins or ends a countdown, and no other hook gets this far.
        let given = self.hand_over_claimed(db, dream);
        swap(db, room, &turn, &taken, "")?;
        given
    }

    fn hand_over_claimed(&self, db: &BridgeStore, dream: &Dream) -> anyhow::Result<Option<String>> {
        let (room, session) = (&*self.room, &*self.session);
        let paths = self.paths();
        let now = duck_window::recent_dreams(&paths, &self.sid(), self.now);
        let mut now = now.iter().filter(|d| duck_window::is_open(d));
        let is_open = now.any(|d| d["id"] == dream.id.as_str());
        if !is_open || !self.first_of_this_prompt(db)? {
            return Ok(None);
        }
        // Its files were read for the plan, a moment ago; what the store says is asked again.
        let Some(peer) = self.free(db, Window::default())? else {
            return Ok(None);
        };
        let way = Way::Inbox { line: true };
        let state = self.with_look(db, |look| send(look, &peer, dream, way, false))?;
        Ok(match state {
            State::Handed => handed(db, room, session)?.map(|waits| waits.item),
            _ => None,
        })
    }

    /// True for one hook of each prompt.
    fn first_of_this_prompt(&self, db: &BridgeStore) -> anyhow::Result<bool> {
        let claim = key(&self.session, "prompt");
        let was = delivery::read(db, &self.room, &claim)?;
        let mine = digest(&self.turn);
        Ok(was != mine && swap(db, &self.room, &claim, &was, &mine)?)
    }
}

/// A plan with the store it was made in. It outlives the bridge's own part of the hook.
pub(crate) struct Carrier {
    pub db: BridgeStore,
    pub prompt: Prompt,
    pub plan: Plan,
}

impl Carrier {
    /// Claim what the plan says. `beside`: the text it has to stand beside, which goes first.
    /// None: nothing goes with this prompt, and nothing changed for the person.
    pub(crate) fn load(&self, beside: &str) -> Option<Load> {
        let Prompt { session, now, .. } = &self.prompt;
        let room = CONTEXT.checked_sub(crate::bridge::PUSH_MAX_BYTES + 1)?;
        if beside.encode_utf16().count() > room {
            return None;
        }
        let first = || matches!(self.prompt.first_of_this_prompt(&self.db), Ok(true));
        let item = match &self.plan {
            Plan::First => {
                return first().then(|| Load {
                    block: String::new(),
                    line: FIRST.into(),
                    ids: Vec::new(),
                });
            }
            Plan::Waiting(item) if first() => item.clone(),
            Plan::Waiting(_) => return None,
            Plan::Dream(dream) => match self.prompt.hand_over(&self.db, dream) {
                Ok(given) => given?,
                Err(error) => {
                    tracing::debug!(error = %store::safe_err(&error), "a dream was not handed over");
                    return None;
                }
            },
        };
        let (question, manual) = question_of(&self.db, &item)?;
        let (block, ids) = self.db.prepare_human_push(session, *now).ok().flatten()?;
        if !ids.contains(&item) || (manual && !claim_manual(&self.db, &self.prompt, &item)) {
            return None;
        }
        ids.contains(&item).then(|| Load {
            block,
            line: sent_line(&question),
            ids,
        })
    }

    /// Call after the load was flushed.
    pub(crate) fn delivered(&self, load: &Load) {
        let Prompt {
            keep, session, now, ..
        } = &self.prompt;
        if load.ids.is_empty() {
            // Only if nobody turned it off meanwhile.
            if duck_setting::read(keep).is_none_or(|kept| kept.on) {
                told(keep);
            }
            return;
        }
        let _ = self.db.mark_pushed(session, &load.ids, *now);
        if !self.db.has_pending_addressed(session, *now).unwrap_or(true) {
            store::clear_addressed_signal(keep, session);
        }
        let _ = self.prompt.with_look(&self.db, settle);
    }

    /// Claude Code's form: one JSON object that holds the plain text of this prompt, `recall`,
    /// as it would have stood alone, after the bridge's block. When anything is in the way the
    /// recall goes out plain, as on any other prompt. True when something was written.
    pub(crate) fn write_claude(self, recall: &str, write: &mut dyn FnMut(&str) -> bool) -> bool {
        let made = self.load(recall).and_then(|load| {
            let context = match (load.block.as_str(), recall) {
                ("", recall) => recall.to_owned(),
                (block, "") => block.to_owned(),
                (block, recall) => format!("{block}\n{recall}"),
            };
            let mut answer = json!({"systemMessage": load.line});
            if !context.is_empty() {
                answer["hookSpecificOutput"] = json!({
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": context,
                });
            }
            Some((serde_json::to_string(&answer).ok()?, load))
        });
        match made {
            Some((answer, load)) => {
                let wrote = write(&answer);
                if wrote {
                    self.delivered(&load);
                }
                wrote
            }
            None => !recall.is_empty() && write(recall),
        }
    }
}

/// Whether Claude Code shows the hook's line in the session `entry` names. Seen in the terminal
/// only (`cli`). The extension's own chat and the desktop app were not tried, so they count as no.
pub(crate) fn claude_shows_a_line(entry: Option<&str>) -> bool {
    entry == Some("cli")
}

/// The question that this item quotes, without secrets: `super::item` cut and cleaned it.
fn question_of(db: &BridgeStore, item: &str) -> Option<(String, bool)> {
    let read = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT json_extract(data, '$.untrusted_dream.question'), COALESCE(json_extract(data, '$.manual_queue'), 0) FROM bridge_items WHERE id=?1",
            [item],
            |r| Ok(r.get::<_, Option<String>>(0)?.map(|question| (question, r.get::<_, bool>(1).unwrap_or(false)))),
        )?)
    });
    read.ok().flatten()
}

/// A queued manual request and Cancel compete for the pending inbox row. The winning hook
/// reserves it before writing, and only a flushed output is a receipt.
fn claim_manual(db: &BridgeStore, prompt: &Prompt, item: &str) -> bool {
    let Ok(Some(waits)) = handed(db, &prompt.room, &prompt.session) else {
        return false;
    };
    if waits.item != item || waits.until <= prompt.now {
        return false;
    }
    let seen = seen_key(&prompt.session, &waits.dream);
    db.with_conn(|c| {
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let claimed = tx.execute(
            "UPDATE bridge_inbox SET state='acked', acked_at=?3 WHERE recipient=?1 AND item_id=?2 AND state='pending'
             AND EXISTS (SELECT 1 FROM bridge_items i JOIN bridge_sessions s ON s.session=?1
             WHERE i.id=?2 AND s.room=i.room AND s.left_at IS NULL AND i.expires_at>?3
             AND s.worktree=i.origin_worktree AND json_extract(i.data,'$.process[0]') IS s.agent_pid
             AND json_extract(i.data,'$.process[1]') IS s.agent_started_at)",
            params![prompt.session, item, prompt.now],
        )?;
        if claimed != 1 { return Ok(false); }
        let changed = tx.execute(
            "UPDATE goal_briefs SET digest='delivering' WHERE room=?1 AND session=?2 AND digest='handed'",
            params![prompt.room, seen],
        )?;
        if changed != 1 { return Ok(false); }
        tx.commit()?;
        Ok(true)
    }).unwrap_or(false)
}

/// Whether the person has to read a line beside this item. When in doubt, yes.
fn needs_line(db: &BridgeStore, item: &str) -> bool {
    db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT COALESCE(json_extract(data, '$.with_prompt'), 0) FROM bridge_items
             WHERE id=?1 AND origin_session=?2",
            params![item, SENDER],
            |r| r.get::<_, bool>(0),
        )
        .optional()?
        .unwrap_or(false))
    })
    .unwrap_or(true)
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

#[cfg(test)]
#[path = "duck_hook_tests.rs"]
mod tests;
