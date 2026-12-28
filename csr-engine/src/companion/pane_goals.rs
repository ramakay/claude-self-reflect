use super::*;
use crate::bridge::{
    goals::{
        derive::charter,
        store::{Feedback, Goal, Proposal},
    },
    scope,
    store::{default_path, BridgeStore},
};
#[cfg(feature = "rune-native")]
use crate::companion::goal_yes::{Answer, GoalRow, Job};
use crate::companion::render::goals::{self, Edit, Mode};
use anyhow::{ensure, Context, Result};

fn step(index: usize, by: isize, count: usize) -> usize {
    (index as isize + by).rem_euclid(count.max(1) as isize) as usize
}

impl Pane {
    #[cfg(feature = "rune-native")]
    pub fn watch_native_goals(&mut self) {
        self.watch_goals = true;
    }

    #[cfg(feature = "rune-native")]
    pub fn native_goal_context_current(&self) -> bool {
        let keep = &self.paths.keep;
        if !scope::is_enabled(keep) {
            return self.goal_room.is_none();
        }
        let current = scope::resolve_room_in(
            keep,
            &self.root,
            std::time::Instant::now() + std::time::Duration::from_millis(80),
        )
        .map(|r| r.0);
        current == self.goal_room
            && current
                .as_deref()
                .map(|id| charter::selected_scope(keep, id))
                == self.goal_scope
    }

    #[cfg(feature = "rune-native")]
    pub(super) fn refresh_native_goals(
        &mut self,
        b: &crate::companion::bridge_view::BridgeSnapshot,
    ) {
        if !self.watch_goals {
            return;
        }
        self.native_weekly = b.card.weekly;
        self.native_leader = None;
        self.native_route = None;
        if b.enabled {
            self.native_route = b
                .card
                .nodes
                .iter()
                .find(|n| n.routing_rank == Some(1))
                .and_then(|n| {
                    n.routing_reason
                        .as_ref()
                        .map(|reason| format!("{} · {}", n.name, reason))
                });
            if let Some(room) = b.room.as_deref() {
                if let Some(m) = b.team.iter().find(|m| m.is_lead()) {
                    self.native_leader = crate::bridge::lead::report::receipt::native_receipt(
                        &self.paths.keep,
                        room,
                        &m.session,
                        m.vendor(),
                        &m.model,
                        &b.team,
                    );
                }
            }
        }
        let selected = b.room.as_deref().map(|id| {
            b.goals
                .as_deref()
                .and_then(|v| v.first())
                .map(|g| g.scope.clone())
                .unwrap_or_else(|| charter::selected_scope(&self.paths.keep, id))
        });
        let moved = self.goal_room != b.room || self.goal_scope != selected;
        if moved || self.goal_data_ready != b.goals.is_some() {
            if self.goal_sheet_open() {
                self.close_popup();
            }
            let answers = std::mem::take(&mut self.goal_ui.answers);
            self.goal_ui = Default::default();
            if !moved {
                // The same goals, unread for a moment: an answer on its way still gets its word.
                self.goal_ui.answers = answers;
            }
        }
        self.goal_scope = selected;
        self.goal_data_ready = b.goals.is_some();
    }

    #[cfg(feature = "rune-native")]
    pub fn native_goals(&self) -> (Option<&[crate::bridge::goals::store::Goal]>, usize, bool) {
        let selected = self.goal_ui.current(&self.goal_list);
        let index = selected
            .and_then(|g| self.goal_list.iter().position(|item| item.id == g.id))
            .unwrap_or(0);
        (
            self.goal_data_ready.then_some(self.goal_list.as_slice()),
            index,
            self.goal_sheet_open(),
        )
    }

    #[cfg(feature = "rune-native")]
    pub fn native_step_goal(&mut self, by: isize) {
        if !self.native_goal_context_current() || self.editing_goal() || self.goal_sheet_open() {
            return;
        }
        let (_, index, _) = self.native_goals();
        self.goal_ui.selected = self
            .goal_list
            .get(step(index, by, self.goal_list.len()))
            .map(|g| g.id);
    }
    #[cfg(feature = "rune-native")]
    pub fn native_room_id(&self) -> Option<&str> {
        self.goal_room.as_deref()
    }

    /// Resolve the seat again at the click, not from the cached drawing.
    #[cfg(feature = "rune-native")]
    pub fn native_copy_join(&mut self, shown: &str) -> bool {
        use crate::companion::paths::{valid_session_id, vendor_session};
        if !self.native
            || self.popup.is_some()
            || self.exporting
            || self.view != "main"
            || !self.instrument_open.bridge
            || !scope::is_enabled(&self.paths.keep)
            || !valid_session_id(&self.sid)
            || self.goal_room.as_deref() != Some(shown)
            || std::env::var_os("CSR_RUNE_SNAPSHOT").is_some()
            || std::env::var("CSR_RUNE_COPY").as_deref() != Ok("1")
        {
            return false;
        }
        let Some((room, folder)) = scope::resolve_room_in(
            &self.paths.keep,
            &self.root,
            std::time::Instant::now() + std::time::Duration::from_millis(80),
        ) else {
            return false;
        };
        if room != shown
            || !std::path::Path::new(&folder).is_absolute()
            || folder.chars().any(char::is_control)
        {
            return false;
        }
        let contact = vendor_session(&self.sid).map_or(self.sid.as_str(), |(_, raw)| raw);
        let Ok(db) = BridgeStore::open_read_only_for_hook(&default_path(&self.paths.keep)) else {
            return false;
        };
        let Ok(Some(peer)) = db.session_by_id(contact) else {
            return false;
        };
        if peer.room != room
            || peer.left_at.is_some()
            || !scope::is_provider_enabled(&self.paths.keep, peer.provider)
            || vendor_session(&self.sid).is_some_and(|(p, _)| p != peer.provider)
            || !self
                .native_team_members()
                .iter()
                .any(|m| m["you"] == true && m["session"] == contact)
        {
            return false;
        }
        self.copy_out=Some(format!("Join CSR room {room} in {folder}.\nStart an agent in this folder with CSR_BRIDGE_INDEPENDENT=1 and the normal CSR hooks enabled.\nCheck consent and confirm the room ID with csr-engine companion bridge status --json. Stop on any mismatch.\nReplace both placeholders with your own provider and session ID.\ncsr-engine companion bridge join --provider '<provider>' --session '<session-id>' --independent\ncsr-engine companion bridge team --session '<session-id>'\nVerify your own independent seat and contact {contact}. Ask that session for your work scope via csr_bridge_publish and read the answer with csr_bridge_pull before editing."));
        true
    }

    #[cfg(feature = "rune-native")]
    pub fn native_goal_room(&self) -> bool {
        self.goal_room.is_some()
    }

    /// Every change the owner makes to a goal in this panel ends here, once it is in the store:
    /// the owner's sessions are told. Returns at once.
    pub(in crate::companion) fn goal_changed(keep: &std::path::Path, room: &str) {
        crate::companion::goal_courier::changed(keep, room);
    }

    /// The room's goals in the store's order, each with the owner's answer as it stands now. A
    /// goal that is being rejected has left. None: they could not be read.
    #[cfg(feature = "rune-native")]
    pub fn native_goal_rows(&self) -> Option<Vec<GoalRow<'_>>> {
        let answers = &self.goal_ui.answers;
        let shown = self.goal_list.iter().filter(|g| !answers.leaving(g.id));
        self.goal_data_ready
            .then(|| shown.map(|g| answers.row(g)).collect())
    }

    /// The owner's answer to one goal, seen at `revision`: shown from now on, and written.
    #[cfg(feature = "rune-native")]
    pub fn native_answer_goal(&mut self, id: i64, revision: i64, answer: Answer) {
        let job = self.goal_job(id, revision, answer);
        self.goal_ui.answers.give(job, id, revision, answer);
    }

    /// A rejected goal cannot come back: the first press asks, the second one rejects.
    #[cfg(feature = "rune-native")]
    pub fn native_reject_goal(&mut self, id: i64, revision: i64) {
        if self.goal_ui.answers.sure == Some(id) {
            self.native_answer_goal(id, revision, Answer::Reject);
        } else {
            self.goal_ui.answers.sure = Some(id);
        }
    }

    /// Whether the goal's Reject was pressed once.
    #[cfg(feature = "rune-native")]
    pub fn native_reject_asked(&self, id: i64) -> bool {
        self.goal_ui.answers.sure == Some(id)
    }

    #[cfg(feature = "rune-native")]
    fn goal_job(&self, id: i64, revision: i64, answer: Answer) -> Result<Job> {
        ensure!(self.persist && !self.exporting, "This view only shows.");
        Ok(Job {
            keep: self.paths.keep.clone(),
            root: self.root.clone(),
            room: self.goal_room.clone().context("No room is open here.")?,
            scope: self.goal_scope.clone().context("No room is open here.")?,
            id,
            revision,
            answer,
        })
    }

    /// Take in the answers that were written since the last look. True: draw.
    #[cfg(feature = "rune-native")]
    pub fn native_goals_settled(&mut self) -> bool {
        let settled = self.goal_ui.answers.settle(&mut self.goal_list);
        if settled {
            crate::companion::bridge_view::forget_room_reads();
        }
        settled
    }

    /// The goal whose page is open, when the goals sheet shows goals and no editor.
    #[cfg(feature = "rune-native")]
    pub fn native_goal_page(&self) -> Option<i64> {
        self.goal_ui.answers.page.map(|(id, _)| id)
    }

    /// Whether the goals sheet is up and shows goals: not the editor, nor a menu.
    #[cfg(feature = "rune-native")]
    pub fn native_goals_shown(&self) -> bool {
        self.goal_sheet_open() && matches!(self.goal_ui.mode, Mode::Browse)
    }

    /// Open one goal's page.
    #[cfg(feature = "rune-native")]
    pub fn native_read_goal(&mut self, id: i64) {
        if self.editing_goal() {
            return;
        }
        let from_list = self.goal_sheet_open();
        if !from_list {
            self.open_goal_sheet();
        }
        self.goal_ui.mode = Mode::Browse;
        self.goal_ui.edit = None;
        self.goal_ui.notice.clear();
        self.goal_ui.selected = Some(id);
        self.goal_ui.answers.sure = None;
        self.goal_ui.answers.page = Some((id, from_list));
    }

    /// From a goal's page back to the full list. False: it was not opened from there.
    #[cfg(feature = "rune-native")]
    pub fn native_leave_goal(&mut self) -> bool {
        self.goal_ui.notice.clear();
        self.goal_ui.answers.page.take().is_some_and(|(_, l)| l)
    }

    /// What the goals sheet says about the last thing it did.
    #[cfg(feature = "rune-native")]
    pub fn native_goal_notice(&self) -> &str {
        &self.goal_ui.notice
    }

    /// When the goal was last checked, and what the check said.
    #[cfg(feature = "rune-native")]
    pub fn native_goal_check(goal: &Goal) -> (Option<String>, Vec<String>) {
        goals::latest_check(goal)
    }

    /// Open the editor (or the list of sources) for one of the sheet's own actions.
    #[cfg(feature = "rune-native")]
    pub fn native_goal_action(&mut self, action: &str) {
        let goal = self.goal_ui.current(&self.goal_list).cloned();
        self.goal_ui.notice.clear();
        if let Err(e) = self.start_goal_action(action, goal) {
            self.goal_ui.notice = e.to_string();
        }
    }

    pub(super) fn should_observe_bridge(&self) -> bool {
        self.persist && !self.exporting && !self.open_goals && !self.goal_sheet_open()
    }

    pub(super) fn open_goal_sheet(&mut self) {
        #[cfg(feature = "rune-native")]
        {
            self.goal_ui.answers.page = None;
        }
        if let Some(index) = self.obs_lines[ObsCard::Bridge as usize]
            .iter()
            .position(|s| s == goals::ID)
        {
            self.open_observation(ObsCard::Bridge, index);
        }
    }

    pub(super) fn goal_sheet_open(&self) -> bool {
        self.popup
            .as_ref()
            .is_some_and(|p| p.card == ObsCard::Bridge && p.line == goals::ID)
    }

    pub fn editing_goal(&self) -> bool {
        self.goal_sheet_open() && matches!(self.goal_ui.mode, Mode::Edit)
    }

    fn start_goal_edit(&mut self, edit: Edit, title: String) {
        self.goal_ui.edit = Some(edit);
        self.goal_ui.text = title;
        self.goal_ui.mode = Mode::Edit;
    }

    pub(super) fn handle_goal_key(&mut self, key: &str) -> bool {
        if !self.goal_sheet_open() {
            if key == "G" && self.view == "main" {
                self.open_goal_sheet();
                return true;
            }
            if key == "m"
                && self
                    .popup
                    .as_ref()
                    .is_some_and(|p| p.card == ObsCard::Bridge && p.line.starts_with("b1_"))
            {
                let key = self.popup.as_ref().unwrap().line.clone();
                if let Err(e) = self.begin_conversion(&key) {
                    self.goal_ui.notice = e.to_string();
                }
                return true;
            }
            return false;
        }
        if let Err(e) = self.goal_key(key) {
            self.goal_ui.notice = e.to_string();
        }
        true
    }

    fn goal_key(&mut self, key: &str) -> Result<()> {
        if matches!(key, "escape" | "esc") {
            if matches!(self.goal_ui.mode, Mode::Browse) {
                self.close_popup();
            }
            self.goal_ui.mode = Mode::Browse;
            self.goal_ui.edit = None;
            self.goal_ui.notice.clear();
            return Ok(());
        }
        let by = match key {
            "up" => -1,
            "down" => 1,
            _ => 0,
        };
        let goal = self.goal_ui.current(&self.goal_list).cloned();
        if matches!(self.goal_ui.mode, Mode::Browse) && matches!(key, "j" | "k") {
            self.scroll_popup(if key == "j" { 1 } else { -1 });
            return Ok(());
        }
        match self.goal_ui.mode {
            Mode::Browse => {
                if by != 0 {
                    let index = goal
                        .as_ref()
                        .and_then(|g| self.goal_list.iter().position(|a| a.id == g.id))
                        .unwrap_or(0);
                    self.goal_ui.selected = self
                        .goal_list
                        .get(step(index, by, self.goal_list.len()))
                        .map(|g| g.id);
                } else if key == "enter" {
                    self.goal_ui.target = goal.as_ref().map(|g| (g.id, g.revision));
                    self.goal_ui.mode = Mode::Actions;
                    self.goal_ui.action = 0;
                }
            }
            Mode::Actions => {
                if self.goal_ui.target != goal.as_ref().map(|g| (g.id, g.revision)) {
                    self.goal_ui.mode = Mode::Browse;
                    anyhow::bail!("Goal changed. Open its actions again.");
                }
                let actions = self.goal_ui.actions(goal.as_ref());
                self.goal_ui.action = step(self.goal_ui.action, by, actions.len());
                if key == "enter" {
                    let feedback = match actions[self.goal_ui.action] {
                        "Confirm" => Feedback::Confirm,
                        "Reject" => Feedback::Reject,
                        "Share with room" => Feedback::Share,
                        action => return self.start_goal_action(action, goal),
                    };
                    let g = goal.context("goal changed")?;
                    let (db, room, _) = self.goal_store(true)?;
                    let at = (g.id, g.revision);
                    db.goal_feedback_again(&room, at, feedback, |_| false)?;
                    Self::goal_changed(&self.paths.keep, &room);
                    self.goal_ui.mode = Mode::Browse;
                    self.goal_ui.notice = format!("Saved goal {}", g.id);
                }
            }
            Mode::Sources => {
                self.goal_ui.source = step(self.goal_ui.source, by, self.goal_ui.sources.len());
                if key == "enter" {
                    let (source, title) = self
                        .goal_ui
                        .sources
                        .get(self.goal_ui.source)
                        .cloned()
                        .context("no eligible source")?;
                    self.start_goal_edit(Edit::Convert(source), title);
                }
            }
            Mode::Edit => match key {
                "enter" => self.save_goal()?,
                "backspace" => {
                    self.goal_ui.text.pop();
                }
                s if s.chars().count() == 1 && self.goal_ui.text.len() + s.len() <= 240 => {
                    self.goal_ui.text.push_str(s)
                }
                _ => {}
            },
        }
        Ok(())
    }

    /// The actions that open an editor or the list of sources.
    fn start_goal_action(&mut self, action: &str, goal: Option<Goal>) -> Result<()> {
        match action {
            "Declare a goal" => {
                self.start_goal_edit(Edit::Declare, String::new());
                return Ok(());
            }
            "Make goal from source" => return self.choose_goal_source(),
            _ => {}
        }
        let g = goal.context("goal changed")?;
        let (edit, text) = match action {
            "Correct" => (Edit::Correct(g.id, g.revision), g.title),
            "Edit check" => (Edit::Check(g.id, g.revision), g.criterion),
            "Change scope" => (Edit::Scope(g.id, g.revision), g.scope),
            _ => anyhow::bail!("no such action"),
        };
        self.start_goal_edit(edit, text);
        Ok(())
    }

    fn goal_store(&self, write: bool) -> Result<(BridgeStore, String, String)> {
        #[cfg(feature = "rune-native")]
        ensure!(
            !self.watch_goals || (self.native_goal_context_current() && self.goal_data_ready),
            "Goals changed or unavailable. Reopen the sheet."
        );
        ensure!(scope::is_enabled(&self.paths.keep), "bridge is off");
        let room = self.goal_room.clone().context("no room")?;
        let selected = charter::selected_scope(&self.paths.keep, &room);
        let db = default_path(&self.paths.keep);
        let store = if write {
            ensure!(self.persist && !self.exporting, "view is read-only");
            BridgeStore::open(&db)?
        } else {
            BridgeStore::open_read_only(&db)?
        };
        Ok((store, room, selected))
    }

    fn begin_conversion(&mut self, key: &str) -> Result<()> {
        let (store, room, _) = self.goal_store(false)?;
        let src = store.conversion_source(&room, key)?;
        self.close_popup();
        self.open_goal_sheet();
        self.start_goal_edit(Edit::Convert(src.alias), src.wording);
        Ok(())
    }

    fn choose_goal_source(&mut self) -> Result<()> {
        let (store, room, scope) = self.goal_store(false)?;
        let mut sources = store.goal_sources(&room, &scope)?;
        let root = self.root.to_string_lossy();
        for dream in self.dreams.dreams(&root) {
            if dream["repo"] == root.as_ref() {
                if let (Some(id), Some(title)) = (dream["id"].as_str(), dream["line"].as_str()) {
                    sources.push((format!("dream:{id}"), title.into()));
                }
            }
        }
        self.goal_ui.sources = sources;
        self.goal_ui.source = 0;
        self.goal_ui.mode = Mode::Sources;
        Ok(())
    }

    fn save_goal(&mut self) -> Result<()> {
        let (db, room, scope) = self.goal_store(true)?;
        let title = &self.goal_ui.text;
        let goal = match self.goal_ui.edit.as_ref().context("no goal editor")? {
            edit @ (Edit::Correct(id, revision)
            | Edit::Check(id, revision)
            // Once only, unlike a yes: words must not take the place of another editor's. The
            // editor stays open and says so.
            | Edit::Scope(id, revision)) => db.goal_feedback(
                &room,
                *id,
                *revision,
                Feedback::Correct {
                    title: matches!(edit, Edit::Correct(..)).then_some(title),
                    criterion: matches!(edit, Edit::Check(..)).then_some(title),
                    scope: matches!(edit, Edit::Scope(..)).then_some(title),
                },
            )?,
            edit => {
                let (alias, origin, shared) = match edit {
                    Edit::Declare => (
                        format!("owner:{}", uuid::Uuid::new_v4()),
                        "Declared by owner".to_owned(),
                        true,
                    ),
                    Edit::Convert(key) => {
                        let src = crate::companion::goals::source(
                            &self.paths,
                            &db,
                            &room,
                            &self.root.to_string_lossy(),
                            key,
                        )?;
                        (src.alias, src.origin, false)
                    }
                    _ => unreachable!(),
                };
                db.propose_goal(
                    &room,
                    &Proposal {
                        scope: &scope,
                        title,
                        actor: "Owner",
                        origin: &origin,
                        alias: &alias,
                        shared,
                        candidate: false,
                        criterion: "",
                    },
                )?
            }
        };
        Self::goal_changed(&self.paths.keep, &room);
        ensure!(goal.feedback != "rejected", "source was rejected");
        self.goal_ui.selected = Some(goal.id);
        self.goal_ui.notice = format!("Saved goal {}", goal.id);
        self.goal_ui.mode = Mode::Browse;
        self.goal_ui.edit = None;
        Ok(())
    }
}

#[cfg(all(test, feature = "rune-native"))]
#[path = "pane_goals_tests.rs"]
mod tests;
