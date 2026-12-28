//! The panel's half of Duck Auto (`bridge::goals::duck` holds the rules and the state): which
//! dream it is about, what the window itself knows, one look at a time on a thread of its own,
//! and what the cards say of it. Nothing runs while no dream is young enough to be sent.
use super::super::{dreams, string, Pane, Paths, Value};
use super::{fresh, identity};
use crate::bridge::{
    goals::duck::{self, dream_of, Look, Mode, Off, State, Wait, Window},
    item::Provider,
    pane_seat, scope,
    store::{self, BridgeStore},
};
use crate::companion::{
    duck_window::{asks, compacts},
    duck_words::{duck_verdict_word, DuckMode, DuckStep},
    paths::vendor_session,
    send, terminal_pace, watch,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Arc, Weak,
    },
    time::{Duration, Instant},
};

/// Between two looks while a countdown runs, while a dream waits for the window, and once it has
/// waited for a while.
const COUNTING: Duration = Duration::from_secs(1);
const WAITING: Duration = Duration::from_secs(5);
const LONG_WAIT: Duration = Duration::from_secs(15);
/// The switch can be changed elsewhere: it is read again this often while the page is drawn.
const MODE_KEPT: Duration = Duration::from_secs(60);
/// How long a key takes at most from the keyboard to the panel, while the terminal keeps up.
const ON_ITS_WAY: Duration = Duration::from_millis(300);
/// How often the panel draws the countdown.
const STEP: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq)]
struct Key {
    root: PathBuf,
    sid: String,
    room: String,
}

/// What one look came to.
struct Seen {
    mode: Mode,
    dream: Option<(String, State)>,
}

#[derive(Default)]
pub(super) struct Auto {
    key: Option<Key>,
    pending: Option<Receiver<Seen>>,
    /// A look holds a weak one of these, and sends nothing once it is gone.
    wanted: Arc<()>,
    next: Option<Instant>,
    mode: Option<Mode>,
    mode_at: Option<Instant>,
    /// The dream the last look was about, and what it came to.
    dream: Option<(String, State)>,
    /// The dreams that are over here, and how each ended.
    over: HashMap<String, State>,
    /// Since when it waits for the same thing.
    since: Option<Instant>,
    /// The page on the screen shows the countdown. Only a face that says so lets one run.
    in_view: bool,
    /// What the last look was told. None, or something else by now: the next look is due at once.
    asked: Option<Asked>,
    /// When the person last took one back: for a moment after that the store may say that it had
    /// gone already.
    back: Option<Instant>,
}
impl Auto {
    /// The look that runs now sends nothing any more. It touches no disk, so it counts from the
    /// moment of the press: on a busy computer the store can take seconds to say the same.
    fn halt(&mut self) {
        self.wanted = Arc::default();
        self.pending = None;
    }
    /// The store has something to say of a dream that was handed over or taken back.
    fn settles(&self) -> bool {
        matches!(self.dream, Some((_, State::Handed)))
            || self.back.is_some_and(|at| at.elapsed() < 3 * WAITING)
    }
}

/// What this panel itself knows for a look: the dream, the agent's last words (they come at the
/// end of a turn), and whether a compaction runs and the countdown would be seen.
#[derive(Clone, Debug, PartialEq)]
struct Asked(Option<String>, Option<blake3::Hash>, bool, bool);

/// None: whoever reads it sees the page that shows the countdown, so the reason is over.
fn why(wait: Wait) -> Option<&'static str> {
    Some(match wait {
        Wait::Working => "Waits until your agent is done",
        Wait::Question => "Waits: your agent asked you something",
        Wait::Focused => "Waits until you leave the agent's prompt",
        Wait::Draft => "Waits: your draft is in the prompt",
        Wait::Unread => "Waits: the prompt cannot be read",
        Wait::NoWindow => "Waits: your agent cannot be reached now",
        Wait::Compact => "Waits until the compact is done",
        Wait::Turn => "Waits for your next prompt",
        Wait::Day => "Waits: ten were sent in a day",
        Wait::Elsewhere => "Waits for a prompt in this window",
        Wait::Slow => "Waits until the terminal keeps up",
        Wait::Unseen => return None,
    })
}
/// Reasons that end with something this panel hears of by itself: a new prompt, the end of a turn.
fn heard_of(wait: Wait) -> bool {
    use Wait::*;
    matches!(wait, Working | Compact | Turn | Day | Elsewhere)
}

fn provider(sid: &str) -> Provider {
    vendor_session(sid).map_or(Provider::Claude, |(vendor, _)| vendor)
}

/// Not over yet: it can still be stopped.
fn under_way(state: &State) -> bool {
    matches!(
        state,
        State::Waiting(_) | State::Counting(_) | State::Handed
    )
}

/// The store and herdr as a look or an Ask uses them. What went out is kept in the dream log.
fn with_look<T>(
    paths: &Paths,
    key: &Key,
    act: impl FnOnce(&Look) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let db = BridgeStore::open(&store::default_path(&paths.keep))?;
    let (root, now) = (key.root.to_string_lossy(), store::now_secs());
    act(&Look {
        keep: &paths.keep,
        db: &db,
        room: &key.room,
        session: identity(&key.sid),
        herdr: &pane_seat::RealHerdr,
        now,
        by_now: &store::now_secs,
        sent: &|dream, state| {
            let row = serde_json::json!({"kind": "duck", "id": dream, "state": state,
                "session": key.sid, "repo": root, "at": now});
            let _ = dreams::keep(paths, &row);
        },
    })
}

/// One look on its own thread: the mode, and the dream if it may go by itself.
fn seen(
    paths: &Paths,
    key: &Key,
    card: Option<&Value>,
    queued: Option<&str>,
    mut window: Window,
    wanted: &Weak<()>,
) -> Seen {
    let mode = duck::mode(
        &paths.keep,
        &key.room,
        identity(&key.sid),
        provider(&key.sid),
    );
    let is_auto = matches!(mode, Mode::Auto { .. });
    let stopped = std::env::var_os("CSR_NO_DREAMING").is_some() || !dreams::dreams_on(paths);
    if key.room.is_empty() || !is_auto && !store::default_path(&paths.keep).is_file() {
        return Seen { mode, dream: None };
    }
    // One the person asked about is looked after also where nothing goes by itself.
    let card = card.filter(|_| is_auto && !stopped);
    let kept = with_look(paths, key, |look| {
        // The dream that was handed over comes first, also after a restart.
        if let Some(handed) = duck::settle(look)? {
            return Ok(Some(handed));
        }
        if let Some(id) = queued {
            let stored = duck::came_to(look.db, look.room, look.session, id)?;
            if let Some(state) = stored {
                return Ok(Some((id.to_owned(), state)));
            }
        }
        let Some(card) = card else {
            return Ok(None);
        };
        let dream = dream_of(card);
        window.compact |= compacts(paths, &key.sid, look.now);
        let in_room = || in_room(paths, &key.root, &key.room);
        // A press in the last moment is on its way still, and one behind pictures that the terminal
        // takes slowly can need seconds.
        let clear = || {
            on_its_way();
            terminal_pace::keeps_up() && !watch::key_waits()
        };
        // Asked last, right before a sending: a press may have come while the log was read.
        let open = || {
            still_open(paths, &key.root.to_string_lossy(), &key.sid, &dream.id)
                && wanted.strong_count() > 0
        };
        let state = duck::look(look, &dream, window, &in_room, &clear, &open)?;
        Ok(Some((dream.id, state)))
    });
    let dream = kept.unwrap_or_else(|error| {
        tracing::debug!(error = %store::safe_err(&error), "a dream's look failed");
        card.map(|card| {
            (
                string(&card["id"]).to_owned(),
                State::Waiting(Wait::NoWindow),
            )
        })
    });
    Seen { mode, dream }
}

/// Leave a key that was just pressed the time to reach the panel.
fn on_its_way() {
    // For a test, until this file is gone; `FILE.in` says that a look stands here.
    let Some(file) = std::env::var_os("CSR_DUCK_TEST_WAY").map(PathBuf::from) else {
        return std::thread::sleep(ON_ITS_WAY);
    };
    if file.exists() {
        let _ = std::fs::write(file.with_extension("in"), "");
    }
    while file.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn in_room(paths: &Paths, root: &Path, room: &str) -> bool {
    let until = Instant::now() + Duration::from_millis(500);
    scope::resolve_room_in(&paths.keep, root, until).is_some_and(|r| r.0 == room)
}

/// Read from the file anew: another panel, or the old one, may have written an answer just now.
fn still_open(paths: &Paths, root: &str, sid: &str, id: &str) -> bool {
    let mut log = dreams::DreamLog::for_session(sid);
    log.poll(paths);
    let now = store::now_secs();
    log.dreams(root)
        .iter()
        .any(|d| d["id"] == id && fresh(d, root, sid, now))
}

impl Pane {
    fn duck_auto_key(&self) -> Option<Key> {
        let (root, sid, room) = self.duck_key()?;
        Some(Key { root, sid, room })
    }

    /// The newest dream that may still go by itself.
    fn duck_candidate(&self, key: &Key, now: f64) -> Option<Value> {
        let root = key.root.to_string_lossy();
        self.dreams.dreams(&root).into_iter().find(|d| {
            fresh(d, &root, &key.sid, now) && !self.duck.auto.over.contains_key(string(&d["id"]))
        })
    }

    /// Take the last look's news and start the next one when it is due. True when a card changed.
    pub fn native_duck_tick(&mut self) -> bool {
        let key = self.duck_auto_key();
        if key != self.duck.auto.key {
            self.duck.auto = Auto {
                key,
                in_view: self.duck.auto.in_view,
                ..Auto::default()
            };
        }
        let Some(key) = self.duck.auto.key.clone() else {
            return false;
        };
        let mut changed = false;
        if let Some(rx) = &self.duck.auto.pending {
            let seen = match rx.try_recv() {
                Ok(seen) => Some(seen),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => None,
            };
            self.duck.auto.pending = None;
            if let Some(seen) = seen {
                changed =
                    self.duck.auto.mode != Some(seen.mode) || self.duck.auto.dream != seen.dream;
                self.duck.auto.mode = Some(seen.mode);
                self.duck.auto.mode_at = Some(Instant::now());
                if self.duck.auto.dream != seen.dream {
                    self.duck.auto.since = Some(Instant::now());
                }
                // The first one that went out had the note beside its countdown: the person was told.
                let went = matches!(seen.dream, Some((_, State::Sent | State::Handed)));
                if went && self.native_duck_note() {
                    self.native_duck_told();
                }
                // A dream that went out stays on show until another one takes its place.
                if let Some((id, state)) = seen.dream {
                    if !under_way(&state) {
                        self.duck.auto.over.insert(id.clone(), state);
                    }
                    self.duck.auto.dream = Some((id, state));
                }
            }
            // From what it found, not from what was known when it began: a countdown that began in
            // it is looked at again in a second.
            self.duck.auto.next = Some(Instant::now() + self.duck_rest());
        }
        let at = Instant::now();
        let card = self.duck_candidate(&key, store::now_secs());
        let said = self.session.as_ref().map(|s| string(&s.data["said"][1]));
        let words = said.map(|said| blake3::hash(said.as_bytes()));
        let window = Window {
            question: said.is_some_and(asks),
            compact: self.compacting,
            unseen: !self.duck.auto.in_view,
        };
        let id = card.as_ref().map(|card| string(&card["id"]).to_owned());
        let asked = Asked(id, words, window.compact, window.unseen);
        let news = self.duck.auto.asked.as_ref() != Some(&asked);
        if !news && self.duck.auto.next.is_some_and(|next| next > at) {
            return changed;
        }
        self.duck.auto.asked = Some(asked);
        let mode_at = self.duck.auto.mode_at;
        let settles = self.duck.auto.settles();
        if !settles && card.is_none() && mode_at.is_some_and(|read| read.elapsed() < MODE_KEPT) {
            // Nothing to send: look again when the log or the page changes.
            self.duck.auto.next = Some(at + WAITING);
            return changed;
        }
        let (tx, rx) = mpsc::channel();
        let paths = self.paths.clone();
        let wanted = Arc::downgrade(&self.duck.auto.wanted);
        let queued = self
            .duck
            .auto
            .dream
            .as_ref()
            .and_then(|(id, state)| (*state == State::Handed).then(|| id.clone()));
        let started = std::thread::Builder::new()
            .name("duck-auto".into())
            .spawn(move || {
                let _ = tx.send(seen(
                    &paths,
                    &key,
                    card.as_ref(),
                    queued.as_deref(),
                    window,
                    &wanted,
                ));
            })
            .is_ok();
        self.duck.auto.pending = started.then_some(rx);
        self.duck.auto.next = Some(at + self.duck_rest());
        changed
    }

    /// Until the next look: soon enough that the countdown ends when it says so.
    fn duck_rest(&self) -> Duration {
        match &self.duck.auto.dream {
            Some((_, State::Counting(until))) => {
                let left = (until - store::now_secs()).max(0.05);
                COUNTING.min(Duration::from_secs_f64(left))
            }
            Some((_, State::Waiting(Wait::Slow))) => COUNTING,
            Some((_, State::Waiting(wait))) if !heard_of(*wait) => WAITING,
            Some(_)
                if self
                    .duck
                    .auto
                    .since
                    .is_some_and(|at| at.elapsed() > MODE_KEPT) =>
            {
                LONG_WAIT
            }
            _ => WAITING,
        }
    }

    /// When the face must draw again for the duck's sake: each step of a countdown, and once when
    /// a look is due or has come back. None: nothing runs.
    pub fn native_duck_wait(&self) -> Option<Duration> {
        let auto = &self.duck.auto;
        auto.key.as_ref()?;
        if matches!(&auto.dream, Some((_, State::Counting(_)))) || auto.pending.is_some() {
            return Some(STEP);
        }
        let news = auto.asked.is_none();
        let waits = match &auto.dream {
            _ if auto.settles() => true,
            Some((_, State::Waiting(_))) => self.duck_goes(),
            _ => news && self.duck_goes(),
        };
        let due = news || auto.next.is_none_or(|next| next <= Instant::now());
        (waits && due).then_some(Duration::ZERO)
    }
    fn duck_goes(&self) -> bool {
        let key = self.duck.auto.key.as_ref();
        key.is_some_and(|key| self.duck_candidate(key, store::now_secs()).is_some())
    }

    /// The dream the cards speak of: the one on its way, else the newest that may go. None: every
    /// dream that waits is too old, or is over.
    pub fn native_duck_next(&self) -> Option<Value> {
        let key = self.duck.auto.key.as_ref()?;
        if let Some((id, _)) = &self.duck.auto.dream {
            let shown = self.native_dreams();
            if let Some(dream) = shown.into_iter().find(|d| d["id"] == id.as_str()) {
                return Some(dream);
            }
        }
        self.duck_candidate(key, store::now_secs())
    }

    pub fn native_duck_mode(&self) -> DuckMode {
        match self.duck.auto.mode {
            _ if self.duck.auto.key.is_none() => DuckMode::Unknown,
            None => DuckMode::Unknown,
            Some(Mode::Auto { .. }) => DuckMode::Auto,
            Some(Mode::Off(Off::Choice)) => DuckMode::Choose,
            Some(Mode::Off(Off::Switch)) => DuckMode::SwitchedOff,
            Some(Mode::Off(Off::Bridge)) => DuckMode::NoBridge,
        }
    }

    /// The one-time note is owed: the default sends dreams and nobody has said so to the person.
    pub fn native_duck_note(&self) -> bool {
        self.duck.auto.mode == Some(Mode::Auto { untold: true })
    }

    /// Whether the page on the screen shows the countdown: else none runs. When that changes, what
    /// a look finds with the old answer is no news, and the next look is due at once. The panel's
    /// first look comes before its first page. True when it changed.
    pub fn native_duck_seen(&mut self, in_view: bool) -> bool {
        let changed = self.duck.auto.in_view != in_view;
        if changed {
            self.duck.auto.in_view = in_view;
            self.duck.auto.pending = None;
            self.duck.auto.asked = None;
        }
        changed
    }

    /// What a card says of this dream's way to the agent. The agent's answer first, then what
    /// this panel sees now, then what the log kept.
    pub fn native_duck_step(&self, dream: &Value, now: f64) -> Option<DuckStep> {
        let said = &dream["verdict"];
        if said.is_object() {
            return Some(DuckStep::Answered {
                verdict: duck_verdict_word(string(&said["verdict"])),
                reason: string(&said["reason"]).to_owned(),
                changed: said["receipt"]["changed"] == true,
            });
        }
        let live = (self.duck.auto.dream.as_ref())
            .filter(|(id, _)| dream["id"] == id.as_str())
            .map(|(_, state)| *state)
            .or_else(|| self.duck.auto.over.get(string(&dream["id"])).copied());
        match (live, string(&dream["duck"])) {
            (Some(State::Gone), _) => Some(DuckStep::Gone),
            (Some(State::Sent), _) | (_, "sent") => Some(DuckStep::Sent),
            (Some(State::Handed), _) => Some(DuckStep::Handed),
            (_, "draft_cleared") => None,
            (_, "in_prompt") => Some(DuckStep::InPrompt),
            (Some(State::Unsure), _) | (_, "unsure") => Some(DuckStep::Unsure),
            (Some(State::Cancelled), _) => Some(DuckStep::Cancelled),
            (Some(State::InPrompt), _) => Some(DuckStep::InPrompt),
            (Some(State::Expired), _) | (_, "expired") => Some(DuckStep::Expired),
            (Some(State::Counting(until)), _) => Some(DuckStep::Counting((until - now).max(0.))),
            (Some(State::Waiting(wait)), _) => why(wait).map(DuckStep::Waiting),
            _ => None,
        }
    }

    /// Stop the dream on its way, for this session and every panel of it. True unless it had gone
    /// out. The dream stays open.
    pub fn native_duck_cancel(&mut self, dream: &str) -> bool {
        let stopped = self.duck_stop(dream);
        if stopped {
            self.duck.auto.dream = Some((dream.to_owned(), State::Cancelled));
            let over = &mut self.duck.auto.over;
            over.insert(dream.to_owned(), State::Cancelled);
        }
        stopped
    }

    /// The person pressed an answer: nothing goes out from here on, before anything is read or
    /// written for it.
    pub(in crate::companion::pane) fn duck_halt(&mut self) {
        self.duck.auto.halt();
    }

    /// The same for a dream the person answers: their answer is what the card says then.
    pub(in crate::companion::pane) fn duck_stop(&mut self, dream: &str) -> bool {
        // Whatever look runs now began before this press.
        self.duck_halt();
        let Some(key) = self.duck_auto_key() else {
            return true;
        };
        self.duck.auto.next = None;
        self.duck.auto.dream = None;
        self.duck.auto.back = Some(Instant::now());
        duck::cancel(&self.paths.keep, &key.room, identity(&key.sid), dream)
    }

    /// Ask sends the dream the duck's own way, with the same item and the same call for the
    /// agent's verdict. The words are what the press came to. None: the Bridge is not on for this
    /// agent, or this panel stands beside none.
    pub(in crate::companion::pane) fn duck_ask(&mut self, card: &Value) -> Option<&'static str> {
        let beside = std::env::var_os("CSR_RUNE_IN_PANE").is_some();
        let mut key = self.duck_auto_key()?;
        let (keep, vendor) = (&self.paths.keep, provider(&key.sid));
        if !scope::is_enabled(keep) || !scope::is_provider_enabled(keep, vendor) {
            return None;
        }
        if !send::owns_dream_press(self.agent.as_deref()) {
            return Some("Use the paired pane");
        }
        if key.room.is_empty() {
            let until = Instant::now() + Duration::from_millis(500);
            key.room = scope::resolve_room_in(keep, &key.root, until)?.0;
        }
        let dream = dream_of(card);
        if self
            .duck
            .auto
            .dream
            .as_ref()
            .is_some_and(|(id, _)| id == &dream.id)
        {
            self.duck.auto.halt();
        }
        let agent = (beside && vendor != Provider::Agy)
            .then_some(self.agent.as_deref())
            .flatten();
        let mut readiness = Ok(());
        let asked = with_look(&self.paths, &key, |look| {
            let state = duck::draft(look, &dream, || {
                let Some(agent) = agent else {
                    readiness = Err(if vendor == Provider::Agy {
                        "Prompt cannot be read"
                    } else {
                        "No agent window"
                    });
                    return None;
                };
                // Read after the store claim, so Auto cannot submit this dream while we look.
                readiness = send::dream_prompt_ready(&self.paths, agent, &key.sid);
                readiness.ok()?;
                let draft = send::dream_draft(card);
                let text = crate::redact::redact_secrets(&draft);
                if !send::valid_draft(&text) || text.contains('\n') {
                    readiness = Err("Dream text cannot be typed");
                    return None;
                }
                readiness = send::dream_prompt_ready(&self.paths, agent, &key.sid);
                readiness.ok()?;
                Some(send::send_verified_draft_for(
                    Some(agent),
                    &text,
                    Some(agent),
                    vendor,
                    (&self.paths, &key.sid),
                ))
            })?;
            if state == State::Cancelled {
                duck::ask_queued(look, &dream)
            } else {
                Ok(Ok(state))
            }
        });
        let state = match asked {
            Ok(Ok(state)) => state,
            Ok(Err(why)) => return Some(why),
            Err(error) => {
                tracing::debug!(error = %store::safe_err(&error), "an Ask failed");
                return Some("The Bridge is busy. Press Ask again");
            }
        };
        let auto = &mut self.duck.auto;
        // Whatever look runs now began before this press.
        if auto.dream.as_ref().is_none_or(|(id, _)| id == &dream.id) {
            (auto.pending, auto.next) = (None, None);
            (auto.since, auto.dream) = (Some(Instant::now()), Some((dream.id.clone(), state)));
        }
        if matches!(state, State::Waiting(_) | State::Counting(_)) {
            auto.over.remove(&dream.id);
        } else {
            auto.over.insert(dream.id, state);
        }
        if state == State::InPrompt {
            if let Some(agent) = agent {
                let _ = send::herdr(&["agent", "focus", agent]);
            }
        }
        Some(match state {
            State::Sent => "Sent to the agent",
            State::Gone => "It had already gone",
            State::Handed => readiness.err().unwrap_or("Goes with your next message"),
            State::InPrompt => "Press Enter there to send",
            State::Expired => "Expired. Press Ask again",
            State::Waiting(_) | State::Counting(_) => "Another dream goes first",
            _ => "Not confirmed",
        })
    }

    /// Whether it waits for the person's next message now.
    pub(in crate::companion::pane) fn duck_handed(&self, dream: &str) -> bool {
        matches!(&self.duck.auto.dream, Some((id, State::Handed)) if id == dream)
    }

    pub fn native_duck_set_auto(&mut self, on: bool) -> bool {
        let Some(key) = self.duck_auto_key() else {
            return false;
        };
        if self.popup.is_some() || self.exporting || self.view != "main" {
            return false;
        }
        if !duck::set_mode(&self.paths.keep, &key.room, identity(&key.sid), on) {
            return false;
        }
        let counting = match &self.duck.auto.dream {
            Some((id, state)) if !on && under_way(state) => Some(id.clone()),
            _ => None,
        };
        if let Some(id) = counting {
            duck::cancel(&self.paths.keep, &key.room, identity(&key.sid), &id);
        }
        self.duck.auto = Auto {
            key: Some(key),
            mode: Some(if on {
                Mode::Auto { untold: false }
            } else {
                Mode::Off(Off::Choice)
            }),
            in_view: self.duck.auto.in_view,
            ..Auto::default()
        };
        true
    }

    /// The person read the note and keeps it on.
    pub fn native_duck_told(&mut self) -> bool {
        let kept = duck::told(&self.paths.keep);
        if kept {
            self.duck.auto.mode = Some(Mode::Auto { untold: false });
        }
        kept
    }

    /// Whether nothing has become of this dream yet on its way to the agent.
    pub(in crate::companion::pane) fn duck_untouched(&self, dream: &str) -> bool {
        // For a test of a slow store: a press gets no answer from it while this file is there.
        if let Some(slow) = std::env::var_os("CSR_DUCK_TEST_SLOW") {
            while Path::new(&slow).exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.duck_auto_key().is_some_and(|key| {
            duck::untouched(&self.paths.keep, &key.room, identity(&key.sid), dream)
        })
    }

    /// The person took their rating back. `free`: nothing but that rating had stopped the dream,
    /// so it may go to the agent again. The numbers and the next look are due at once.
    pub(in crate::companion::pane) fn duck_undone(&mut self, dream: &str, free: bool) {
        self.duck.next = None;
        let Some(key) = self.duck_auto_key().filter(|_| free) else {
            return;
        };
        self.duck.auto.pending = None;
        self.duck.auto.next = None;
        duck::reopen(&self.paths.keep, &key.room, identity(&key.sid), dream);
    }
}

#[cfg(test)]
#[path = "pane_duck_auto_tests.rs"]
mod tests;
