//! What a press, a key or a scroll changes in `Pane`, and how its picture is handed over: as PNG
//! to the terminal, or as plain pixels to the picture panel (`bin/csr-rune.rs`). Moved out of
//! `pane.rs` (the 2,000-line cap).
use super::*;

/// The native window uses the same hit geometry without the Kitty wire encoding.
#[cfg(feature = "rune-native")]
#[derive(Clone)]
pub struct NativeSurface {
    pub width: u32,
    pub height: u32,
    pub rgba: std::sync::Arc<[u8]>,
}

#[cfg(feature = "rune-native")]
impl Pane {
    pub fn enable_native(&mut self) {
        self.native = true;
        self.pixels = true;
        self.enable_cards();
        self.instrument_kept = None;
    }
    /// This session's compactor (`compact_press::view`), read now from its own small files.
    pub fn native_compact(&self, now: f64) -> Value {
        crate::companion::compact_press::view(&self.paths, &self.sid, now)
    }
    pub fn native_compact_press(&self, id: &str) -> crate::companion::compact_press::Did {
        use crate::companion::compact_press::{press, Did};
        if self.exporting {
            return Did::Nothing;
        }
        press(&self.paths, &self.sid, id)
    }
    pub fn native_presented(&mut self, now: f64) {
        if self.native {
            self.arrival_shown(now);
            self.poll_duck();
        }
    }
    pub fn edition_turn(&mut self, id: &str) -> bool {
        if self.popup.is_some() || !self.instrument_open.bridge || id.is_empty() {
            return false;
        }
        let Some(index) = self.drawn_items[ObsCard::Bridge as usize]
            .iter()
            .position(|v| v["id"] == id)
        else {
            return false;
        };
        self.open_observation(ObsCard::Bridge, index)
    }
    /// Open the same turn detail, with the other turns' files included for a folded edit run.
    pub fn edition_turn_group(&mut self, ids: &[String]) -> bool {
        let Some(first) = ids.first() else {
            return false;
        };
        if !self.edition_turn(first) {
            return false;
        }
        if ids.len() > 1 {
            if let Some(popup) = self.popup.as_mut() {
                popup.group = ids.to_vec();
            }
        }
        true
    }

    /// Stage the start request in the verified lead's prompt, using the existing
    /// draft workflow. Resolve the offer again at the press; a stale card cannot
    /// authorize a different lane or start a worker.
    pub fn edition_start_waiting(&mut self, task: &str, lane: &str) -> bool {
        use crate::bridge::{lead, routing, scope};
        if self.exporting || self.popup.is_some() || !self.instrument_open.bridge {
            return false;
        }
        let keep = &self.paths.keep;
        let Some((room, _)) = scope::resolve_room_in(
            keep,
            &self.root,
            std::time::Instant::now() + std::time::Duration::from_millis(80),
        ) else {
            return false;
        };
        let sid = crate::companion::paths::vendor_session(&self.sid)
            .map_or(self.sid.as_str(), |(_, id)| id);
        let Some(current) = lead::current(keep, &room).filter(|lead| lead.origin.session == sid)
        else {
            return false;
        };
        let Some((fresh_task, fresh_lane, _, task_id)) = routing::fresh_waiting_offer(
            keep,
            &self.root,
            &room,
            sid,
            crate::companion::paths::now(),
        ) else {
            return false;
        };
        if fresh_task != task || fresh_lane != lane {
            return false;
        }
        let text = format!("Start the waiting bridge task {task} using the offered helper lane {lane}. Verify its brief and worktree, pass the task label to bridge run, and honor all consent, approval and quota checks.");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let Some(agent) = send::agent_pane(self.agent.as_deref()) else {
            return false;
        };
        let send::Session::Id(attached) = send::session_state(&self.paths, &agent) else {
            return false;
        };
        if crate::companion::paths::vendor_session(&attached)
            .map_or(attached.as_str(), |(_, id)| id)
            != sid
        {
            return false;
        }
        let sent = send::send_verified_draft_for(
            Some(&agent),
            &text,
            self.agent.as_deref(),
            current.origin.provider,
            (&self.paths, &self.sid),
        );
        if sent {
            crate::bridge::helper_assignment::panel_offer(keep, &room, sid, &task_id, lane);
            send::focus_back();
        }
        sent
    }
    pub fn edition_handoff(&mut self, index: usize) {
        if self.popup.is_none() && self.instrument_open.threads {
            if let Some(thread) = self
                .edition
                .timeline
                .get(index)
                .and_then(|r| r.thread.clone())
            {
                self.open_handoff(&thread);
            }
        }
    }
}

impl Pane {
    pub(super) fn present_image(
        &mut self,
        pm: tiny_skia::Pixmap,
        owned: bool,
    ) -> image::ImageResult<Vec<u8>> {
        #[cfg(feature = "rune-native")]
        if self.native {
            let (width, height) = (pm.width(), pm.height());
            // Only the whole page (`owned`) is left empty while nobody sees it.
            use crate::companion::render::resample::unseen_pixels;
            let empty = owned.then(|| unseen_pixels(width, height));
            self.surface = Some(NativeSurface {
                width,
                height,
                rgba: empty
                    .flatten()
                    .unwrap_or_else(|| pm.take_demultiplied().into()),
            });
            return Ok(Vec::new());
        }
        self.encodes += 1;
        if owned {
            crate::companion::render::raster::png_owned(pm)
        } else {
            crate::companion::render::raster::png(&pm)
        }
    }
    /// One press enables dreams in this HOME's settings.json. Never calls the live host config API.
    pub(super) fn press_dreams_offer(&mut self) -> bool {
        if let Some((provider, _)) = crate::companion::paths::vendor_session(&self.sid) {
            return self.set_vendor_dreams(provider, true);
        }
        match enable_dreams_in_home(&self.paths.home) {
            Ok(()) => {
                self.offer_notice = None;
            }
            Err(notice) => {
                self.offer_notice = Some(notice);
            }
        }
        true
    }
    fn set_vendor_dreams(&mut self, provider: crate::bridge::item::Provider, on: bool) -> bool {
        self.offer_notice = crate::companion::neon::native::set(&self.paths, provider, on)
            .err()
            .map(|e| e.to_string());
        true
    }
    #[cfg(feature = "rune-native")]
    pub fn native_what_if(&self) -> Option<(&'static str, bool, Option<String>)> {
        let (provider, _) = crate::companion::paths::vendor_session(&self.sid)?;
        let label = if crate::companion::neon::selected(&self.paths) {
            match self.edition.reader {
                "Codex Sol" => "Codex reads on your ChatGPT plan",
                "Claude via AGY" => "Claude through agy reads on your Google plan",
                "GPT via AGY" => "GPT through agy reads on your Google plan",
                "Claude" => "Claude reads on your Claude plan",
                _ => "Your chosen agy reader uses your Google plan",
            }
        } else {
            match provider {
                crate::bridge::item::Provider::Codex => "Codex reads on your ChatGPT plan",
                crate::bridge::item::Provider::Agy => "agy reads on your Google plan",
                _ => return None,
            }
        };
        Some((
            label,
            crate::companion::neon::native::enabled(&self.paths, provider),
            self.edition
                .reader_status
                .strip_prefix(" · ")
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned),
        ))
    }
    #[cfg(feature = "rune-native")]
    pub fn native_toggle_what_if(&mut self) -> bool {
        let Some((provider, _)) = crate::companion::paths::vendor_session(&self.sid) else {
            return false;
        };
        let on = !crate::companion::neon::native::enabled(&self.paths, provider);
        self.set_vendor_dreams(provider, on)
    }
    pub(super) fn map_key(&mut self) {
        if self.view != "main" || !self.map.shown.is_object() {
            return;
        }
        if crate::companion::shiftmap::map_open(&self.open) {
            self.open = Value::Null;
            self.sent = Value::Null;
        } else {
            self.open = json!("shifts");
            self.sent = Value::Null;
            self.tall = true;
        }
    }
    pub fn scroll(&mut self, step: isize) {
        if self.view == "main"
            && (self.instrument_open.agents
                || self.instrument_open.changes
                || self.instrument_open.threads
                || self.instrument_open.dreams
                || self.instrument_open.bridge)
        {
            self.instrument_open.scroll = self.instrument_open.scroll.saturating_add_signed(step);
            return;
        }
        let top = match self.view.as_str() {
            "main" => &mut self.top,
            "summary" => &mut self.summary_top,
            "threads" => &mut self.threads_top,
            _ => return,
        };
        *top = top.saturating_add_signed(step);
    }
    /// A click on a thread's answers: drop and later are kept in the log; the two asks are typed
    /// into Claude's prompt, unsent, and kept as sent.
    pub(super) fn lost_click(&mut self, act: &Value, col: usize, now: f64) {
        let pick = array(&act["spans"])
            .iter()
            .find(|s| num(&s[0]) <= col as f64 && (col as f64) < num(&s[1]))
            .map(|s| string(&s[2]).to_owned());
        let project = threads::project_of(self.session.as_ref());
        match pick.as_deref() {
            Some(pick @ ("drop" | "later")) => threads::keep_lost(
                &self.paths,
                string(&act["lost"]),
                pick,
                now,
                project.as_deref(),
                json!({}),
            ),
            // the full handoff: the same popup the Monologue opens, with copy draft and enter in
            // Claude Code
            Some("open") => self.open_handoff(&act["thread"]),
            Some(pick @ ("side" | "sub")) => {
                let agent = send::agent_pane(self.agent.as_deref());
                let ask = string(&act["asks"][pick]).to_owned();
                let handoff = (pick == "sub")
                    .then(|| threads::new_handoff(&self.paths, &self.sid, string(&act["lost"])))
                    .flatten();
                let went = match &handoff {
                    Some((_, envelope)) => send::send_draft_for(
                        agent.as_deref(),
                        &format!("{ask}\n{envelope}"),
                        self.agent.as_deref(),
                        crate::companion::vendor_copy::session_provider(&self.sid),
                        None,
                    ),
                    None => send::send_single_line(agent.as_deref(), &ask),
                };
                self.sent = json!([act["item"], went, now]);
                if went {
                    let more = match &handoff {
                        Some((request, _)) => json!({"how": pick, "request": request}),
                        None => json!({"how": pick}),
                    };
                    threads::keep_lost(
                        &self.paths,
                        string(&act["lost"]),
                        "sent",
                        now,
                        project.as_deref(),
                        more,
                    );
                }
                send::focus_back();
            }
            _ => (),
        }
    }
}
