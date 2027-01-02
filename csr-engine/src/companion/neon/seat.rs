use super::{
    meter,
    routing::{self, Lane, Plan, Remote},
    view, Seat, MODEL,
};
use crate::companion::{
    agy_login::{self, NotStarted},
    paths::valid_id,
    private,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, fs::File, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::{sleep_until, Instant},
};

const SETTINGS: &str = r#"{"useG1Credits":false,"toolPermission":"strict","permissions":{"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","unsandboxed(*)","mcp(*)"]}}"#;
/// A read uses the plan's own sign-in, never one of these.
const OTHER_LOGINS: [&str; 8] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_GEMINI_BASE_URL",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "AGY_ADC_AUTH",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
];
const STATE_ERROR: &str = "neon-error:reader state";
pub(crate) const READER_BUSY: &str = "neon-denied:reader busy";
const READER_POLL: Duration = Duration::from_millis(250);

#[cfg(test)]
#[tokio::test]
async fn qualified_reader_sessions_send_only_the_selected_vendors_transcript() {
    use crate::companion::paths::Paths;
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().into());
    fs::create_dir_all(&paths.keep).unwrap();
    fs::write(paths.keep.join("reader"), "neon").unwrap();
    fs::write(paths.keep.join("agy-usage.json"), json!({"at":1000,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":0.5}]}]}).to_string()).unwrap();
    let binary = home.path().join("reader-fixture");
    crate::exec_script::write_executable(
        &binary,
        include_str!("../../../tests/fixtures/companion/neon-agy.sh"),
    );
    let seat = Seat { paths, binary };
    let mirrors = crate::mirror::transcripts_dir(seat.paths.db.parent().unwrap());
    for vendor in ["codex", "agy"] {
        let dir = mirrors.join(format!("agent-{vendor}"));
        fs::create_dir_all(&dir).unwrap();
        let row = json!({"type":"user","message":{"content":format!("{vendor} fixture message")}});
        fs::write(
            dir.join("same-id.jsonl.zst"),
            zstd::stream::encode_all(format!("{row}\n").as_bytes(), 1).unwrap(),
        )
        .unwrap();
    }
    for (vendor, other) in [("codex", "agy"), ("agy", "codex")] {
        // A child that another test is starting can hold a copy of the freed lock for a moment.
        let wait = seat.wait_for_reader(Instant::now() + Duration::from_secs(10));
        let id = format!("{vendor}:same-id");
        let lock = wait.await.unwrap();
        seat.read_locked(&id, "Read", 1000., lock).await.unwrap();
        let sent = fs::read_to_string(seat.paths.keep.join("neon/stdin")).unwrap();
        assert!(sent.contains(&format!("{vendor} fixture message")));
        assert!(!sent.contains(&format!("{other} fixture message")));
    }
}

#[cfg(test)]
#[tokio::test]
async fn native_agy_child_requires_positive_login_and_uses_private_read_only_command() {
    let home = tempfile::tempdir().unwrap();
    let paths = crate::companion::paths::Paths::new(home.path().into());
    let work = paths.keep.join("neon/work");
    std::fs::create_dir_all(&work).unwrap();
    let binary = home.path().join("synthetic-agy-reader");
    crate::exec_script::write_executable(
        &binary,
        r#"#!/bin/sh
set -eu
if [ "$1" = login ]; then
  if [ -f ../signed-out ]; then echo 'not signed in' >&2; exit 1; fi
  exit 0
fi
printf '%s\n' "$@" > ../native-argv
printf '%s %s %s\n' "$CSR_NO_BRIDGE" "$CSR_NO_DREAMING" "$CSR_DISABLE_RECURSIVE_HOOKS" > ../native-env
cat > ../native-stdin
echo '{"event":"result","result":{"status":"SUCCESS","conversation_id":"synthetic","response":"dream: none","usage":{"input_tokens":10,"cache_read_tokens":5,"output_tokens":4}}}'
"#,
    );
    let seat = Seat { paths, binary };
    let disabled = work.join("../signed-out");
    std::fs::write(&disabled, "").unwrap();
    let input = message("Read", "synthetic current session").unwrap();
    assert_eq!(
        seat.call(&work, MODEL, None, &input, true).await.err(),
        Some("neon-denied:Gemini signed out")
    );
    assert!(!work.join("../native-argv").exists());
    std::fs::remove_file(disabled).unwrap();
    let answer = seat.call(&work, MODEL, None, &input, true).await.unwrap();
    assert_eq!(
        answer.usage.input_tokens + answer.usage.cache_read_tokens + answer.usage.output_tokens,
        19
    );
    let argv = std::fs::read_to_string(work.join("../native-argv")).unwrap();
    assert!(argv.contains(&format!("--model\n{MODEL}\n")));
    assert!(argv.contains("--sandbox\n"));
    assert!(argv.contains("\"useG1Credits\":false"));
    assert_eq!(
        std::fs::read_to_string(work.join("../native-env")).unwrap(),
        "1 1 1\n"
    );
}

#[cfg(test)]
#[test]
fn a_copy_of_the_lock_in_a_starting_child_does_not_keep_the_reader_busy() {
    let home = tempfile::tempdir().unwrap();
    let paths = crate::companion::paths::Paths::new(home.path().into());
    std::fs::create_dir_all(&paths.keep).unwrap();
    let binary = home.path().join("unused");
    let seat = Seat { paths, binary };
    let lock = seat.try_reader().unwrap();
    let copy = lock.file.try_clone().unwrap();
    assert_eq!(seat.try_reader().err(), Some(READER_BUSY));
    drop(lock);
    assert!(seat.try_reader().is_ok());
    drop(copy);
}

pub(crate) struct ReaderLock {
    file: File,
}

impl Drop for ReaderLock {
    /// Closing the file is not enough: a child another thread is starting
    /// holds a copy of it until exec, and the lock would live on in that copy.
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

pub(super) struct VendorRead<'a> {
    pub view: view::View,
    pub start: &'a (dyn Fn(f64) -> Result<(), &'static str> + Sync),
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    started: Option<f64>,
    thread: Option<Thread>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Thread {
    id: String,
    cursor: view::Cursor,
    usage: Usage,
}

#[derive(Default, Deserialize, Serialize)]
struct Usage {
    input_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
}

#[derive(Deserialize)]
struct Answer {
    conversation_id: String,
    response: String,
    status: String,
    usage: Usage,
    duration_seconds: Option<f64>,
}

fn message(prompt: &str, transcript: &str) -> Result<Vec<u8>, &'static str> {
    let prefix = format!(
        "{}\n\nAnswer from the transcript below only. Do not call tools.\n",
        crate::redact::redact_secrets(prompt)
    );
    let frame = |tail: &str| {
        let mut bytes = json!({"event":"user","message":{"content":format!("{prefix}{tail}")}})
            .to_string()
            .into_bytes();
        bytes.push(b'\n');
        bytes
    };
    let budget = view::CAP
        .checked_sub(frame("").len())
        .ok_or("neon-error:prompt too large")?;
    // Count the actual stream encoding, including JSON escapes, before choosing a UTF-8 suffix.
    let mut start = transcript.len();
    let mut size = 0;
    for (i, c) in transcript.char_indices().rev() {
        size += match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => c.len_utf8(),
        };
        if size > budget {
            break;
        }
        start = i;
    }
    let tail = &transcript[start..];
    Ok(frame(
        if start > 0 && !transcript[..start].ends_with('\n') {
            tail.split_once('\n')
                .map(|(_, rest)| rest)
                .filter(|rest| !rest.is_empty())
                .unwrap_or(tail)
        } else {
            tail
        },
    ))
}

impl Seat {
    pub(super) fn try_reader(&self) -> Result<ReaderLock, &'static str> {
        let keep = &self.paths.keep;
        let file = private::open_private(&keep.join("neon/reader.lock"), true, keep)
            .map_err(|_| STATE_ERROR)?;
        file.try_lock_exclusive().map_err(|error| {
            if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
                READER_BUSY
            } else {
                STATE_ERROR
            }
        })?;
        Ok(ReaderLock { file })
    }

    pub(crate) async fn wait_for_reader(
        &self,
        deadline: Instant,
    ) -> Result<ReaderLock, &'static str> {
        while Instant::now() < deadline {
            match self.try_reader() {
                Err(READER_BUSY) => sleep_until((Instant::now() + READER_POLL).min(deadline)).await,
                result => return result,
            }
        }
        Err(READER_BUSY)
    }

    pub(crate) async fn read(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
    ) -> Result<Value, &'static str> {
        self.read_locked(session, prompt, now, self.try_reader()?)
            .await
    }

    /// One question that needs no session (an agent's reply judged against a dream): the same
    /// agy child, model, sandbox, meter and scrubber gates as `read`, but no transcript, no thread
    /// and none of a session's state is touched, so it cannot disturb that session's next read.
    pub(crate) async fn ask(&self, prompt: &str, now: f64) -> Result<Value, &'static str> {
        self.ask_for(prompt, now, None).await
    }

    pub(crate) async fn ask_for(
        &self,
        prompt: &str,
        now: f64,
        remote: Option<&Remote>,
    ) -> Result<Value, &'static str> {
        let _reader = self.try_reader()?;
        let paths = &self.paths;
        if let Some(remote) = remote {
            routing::check_remote(remote, now)?;
        } else {
            let (at, group) = meter(paths);
            if !at.is_some_and(|t| (0.0..=600.0).contains(&(now - t))) {
                return Err("neon-denied:stale meter");
            }
            if super::weekly_left(&group, now).ok_or("neon-denied:unknown meter")? <= 0.2 {
                return Err("neon-denied:Gemini ≥80% used");
            }
        }
        if crate::redact::scrub_disabled() {
            return Err("neon-denied:scrubber off");
        }
        if !super::selected(paths) && !remote.is_some_and(Remote::still_authorized) {
            return Err("neon-denied:reader switched off");
        }
        let work = paths.keep.join("neon/work");
        if work.ancestors().any(|p| p.join(".git").exists()) {
            return Err("neon-error:workspace inside repository");
        }
        private::ensure_dir(&work, &paths.keep).map_err(|_| STATE_ERROR)?;
        if std::fs::read_dir(&work)
            .map_err(|_| STATE_ERROR)?
            .next()
            .is_some()
        {
            return Err("neon-error:workspace occupied");
        }
        let input = message(
            prompt,
            "No transcript is attached. Answer from the request above only.\n",
        )?;
        let model = remote.map_or(MODEL, |r| r.model.as_str());
        if remote.is_some_and(|r| r.lane == Lane::CodexSol) {
            return super::codex::call(&self.binary, &work, model, &input).await;
        }
        let answer = self.call(&work, model, None, &input, false).await?;
        Ok(json!({"isAnswered":true,"text":answer.response,
            "usage":{"input_tokens":answer.usage.input_tokens,
                "cache_read_input_tokens":answer.usage.cache_read_tokens,
                "output_tokens":answer.usage.output_tokens},
            "duration_seconds":answer.duration_seconds}))
    }

    pub(crate) async fn read_locked(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
        reader: ReaderLock,
    ) -> Result<Value, &'static str> {
        self.read_locked_for(session, prompt, now, reader, None, None)
            .await
    }

    pub(crate) async fn read_routed(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
        remote: &Remote,
        plan: Option<&Plan>,
    ) -> Result<Value, &'static str> {
        self.read_locked_for(session, prompt, now, self.try_reader()?, Some(remote), plan)
            .await
    }

    pub(crate) async fn read_locked_for(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
        reader: ReaderLock,
        remote: Option<&Remote>,
        plan: Option<&Plan>,
    ) -> Result<Value, &'static str> {
        self.read_inner(session, prompt, now, reader, (remote, plan), None)
            .await
    }

    pub(super) async fn read_vendor(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
        reader: ReaderLock,
        plan: &Plan,
        input: VendorRead<'_>,
    ) -> Result<Value, &'static str> {
        let remote = plan
            .remote
            .as_ref()
            .ok_or("reader-denied:no eligible reader")?;
        self.read_inner(
            session,
            prompt,
            now,
            reader,
            (Some(remote), Some(plan)),
            Some(input),
        )
        .await
    }

    async fn read_inner(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
        _reader: ReaderLock,
        route: (Option<&Remote>, Option<&Plan>),
        vendor: Option<VendorRead<'_>>,
    ) -> Result<Value, &'static str> {
        let (remote, plan) = route;
        let paths = &self.paths;
        let lane = remote.map_or(Lane::Neon, |r| r.lane);
        let model = remote.map_or(MODEL, |r| r.model.as_str());
        let folder = if lane == Lane::Neon {
            "neon/sessions".to_owned()
        } else {
            format!("neon/{}/sessions", lane.slug())
        };
        let path = paths.kept_file(&folder, session).ok_or(STATE_ERROR)?;
        let opened = Instant::now();
        if let Some(remote) = remote {
            routing::check_remote(remote, now)?;
        } else {
            let (at, group) = meter(paths);
            if !at.is_some_and(|t| (0.0..=600.0).contains(&(now - t))) {
                return Err("neon-denied:stale meter");
            }
            if super::weekly_left(&group, now).ok_or("neon-denied:unknown meter")? <= 0.2 {
                return Err("neon-denied:Gemini ≥80% used");
            }
        }
        if crate::redact::scrub_disabled() {
            return Err("neon-denied:scrubber off");
        }
        let mut state: State = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| STATE_ERROR)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(_) => return Err(STATE_ERROR),
        };
        let gap = state.started.map(|at| now - at);
        if gap.is_some_and(|s| s < 180.) {
            return Err("neon-denied:rate limit");
        }
        let old = state.thread.take().filter(|_| {
            vendor.is_none()
                && gap.is_some_and(|s| s < 300.)
                && state.model.as_deref().unwrap_or(MODEL) == model
        });
        let (view, start) = if let Some(vendor) = vendor {
            (vendor.view, Some(vendor.start))
        } else {
            (
                self.read_view(session, old.as_ref().map(|t| t.cursor.clone()))
                    .await?,
                None,
            )
        };
        let previous = old.filter(|_| view.resumed);
        if previous.is_none() && view.text.is_empty() {
            return Err("neon-error:empty view");
        }
        let work = paths.keep.join("neon/work");
        if work.ancestors().any(|p| p.join(".git").exists()) {
            return Err("neon-error:workspace inside repository");
        }
        private::ensure_dir(&work, &paths.keep).map_err(|_| STATE_ERROR)?;
        if std::fs::read_dir(&work)
            .map_err(|_| STATE_ERROR)?
            .next()
            .is_some()
        {
            return Err("neon-error:workspace occupied");
        }
        let save = |s: &State| {
            private::write_atomic(&path, &json!(s).to_string(), &paths.keep)
                .map_err(|_| STATE_ERROR)
        };
        state.started = Some(now);
        state.model = Some(model.to_owned());
        if !super::selected(paths) && !remote.is_some_and(Remote::still_authorized) {
            return Err("neon-denied:reader switched off");
        }
        let input = message(prompt, &view.text)?;
        let dispatch_at = now + opened.elapsed().as_secs_f64();
        if let Some(remote) = remote {
            routing::check_remote(remote, dispatch_at)?;
        }
        if let Some(plan) = plan {
            if !plan.record_at(true, dispatch_at).map_err(|_| STATE_ERROR)? {
                return Err("neon-denied:rate limit");
            }
        }
        save(&state)?; // An interrupted resume has an unknown position. Never replay it.
        if let Some(start) = start {
            start(dispatch_at)?;
        }
        if lane == Lane::CodexSol {
            let result = super::codex::call(&self.binary, &work, model, &input).await;
            if let Some(plan) = plan.filter(|_| result.is_err()) {
                plan.failed(now + opened.elapsed().as_secs_f64());
            }
            return result;
        }
        let answer = self
            .call(
                &work,
                model,
                previous.as_ref().map(|t| t.id.as_str()),
                &input,
                remote.is_some_and(|r| r.native_session.is_some()),
            )
            .await;
        if let Some(plan) = plan.filter(|_| answer.is_err()) {
            plan.failed(now + opened.elapsed().as_secs_f64());
        }
        let answer = answer?;
        let baseline = previous.map(|t| t.usage).unwrap_or_default();
        let delta = |n: u64, old: u64| n.checked_sub(old).ok_or("neon-error:usage decreased");
        let usage = json!({
            "input_tokens":delta(answer.usage.input_tokens, baseline.input_tokens)?,
            "cache_read_input_tokens":delta(answer.usage.cache_read_tokens, baseline.cache_read_tokens)?,
            "output_tokens":delta(answer.usage.output_tokens, baseline.output_tokens)?
        });
        state.thread = Some(Thread {
            id: answer.conversation_id,
            cursor: view.cursor,
            usage: answer.usage,
        });
        save(&state)?;
        Ok(
            json!({"isAnswered":true,"text":answer.response,"usage":usage,"duration_seconds":answer.duration_seconds}),
        )
    }

    async fn read_view(
        &self,
        session: &str,
        cursor: Option<view::Cursor>,
    ) -> Result<view::View, &'static str> {
        let paths = self.paths.clone();
        let sid = session.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut vendor = crate::import::agent_transcripts::pane_source::View::default();
            let transcript = if crate::companion::paths::vendor_session(&sid).is_some() {
                vendor.refresh(&paths, &sid).map(Path::to_owned)
            } else {
                paths.transcript(&sid)
            }
            .ok_or("neon-error:no transcript")?;
            view::read(&transcript, cursor.as_ref()).map_err(|_| "neon-error:session view")
        })
        .await
        .map_err(|_| "neon-error:session view")?
    }

    async fn call(
        &self,
        work: &Path,
        model: &str,
        resume: Option<&str>,
        input: &[u8],
        native: bool,
    ) -> Result<Answer, &'static str> {
        let (binary, keep) = (self.binary.clone(), self.paths.keep.clone());
        let probe_work = work.to_owned();
        let quiet = tokio::task::spawn_blocking(move || {
            let mut ask = std::process::Command::new(binary);
            ask.current_dir(probe_work)
                .env("CSR_NO_BRIDGE", "1")
                .env("CSR_NO_HOST_MEMORY", "1")
                .env("CSR_NO_DREAMING", "1")
                .env("CSR_NO_PANE", "1");
            ask.env("CSR_DISABLE_RECURSIVE_HOOKS", "1");
            OTHER_LOGINS.iter().for_each(|key| {
                ask.env_remove(key);
            });
            if native {
                agy_login::before_reader(ask, &keep)
            } else {
                agy_login::before_run(ask, &keep)
            }
        })
        .await
        .map_err(|_| "neon-error:agy start")?
        .map_err(|why| match why {
            NotStarted::SignedOut => "neon-denied:Gemini signed out",
            NotStarted::Offline => "neon-denied:Google not reached",
            NotStarted::Browser(_) => "neon-error:agy start",
        })?;
        let mut cmd = Command::new(&self.binary);
        #[cfg(unix)]
        cmd.process_group(0);
        for key in [
            "HERDR_PANE_ID",
            "HERDR_SOCKET_PATH",
            "HERDR_TAB_ID",
            "HERDR_WORKSPACE_ID",
        ] {
            cmd.env_remove(key);
        }
        OTHER_LOGINS.iter().for_each(|key| {
            cmd.env_remove(key);
        });
        let seconds = if resume.is_some() { 60 } else { 120 };
        cmd.args([
            "-p=",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            model,
            "--effort",
            "high",
            "--sandbox",
            "--disable-slash-commands",
            "--settings",
            SETTINGS,
            "--print-timeout",
            &format!("{seconds}s"),
        ]);
        if let Some(id) = resume {
            cmd.args(["--resume", id]);
        }
        let mut child = cmd
            .current_dir(work)
            .env("CSR_NO_BRIDGE", "1")
            .env("CSR_NO_NEON", "1")
            .env("CSR_NO_HOST_MEMORY", "1")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_PANE", "1")
            .env("CSR_DISABLE_RECURSIVE_HOOKS", "1")
            .envs(quiet)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "neon-error:agy start")?;
        let mut stdin = child.stdin.take().ok_or("neon-error:stdin")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("neon-error:stdout")?).lines();
        let result = tokio::time::timeout(Duration::from_secs(seconds), async {
            let send = async move { stdin.write_all(input).await.map_err(|_| "neon-error:stdin") };
            let receive = async {
                let mut answer = None;
                let mut active = HashSet::new();
                while let Some(line) = lines.next_line().await.map_err(|_| "neon-error:stdout")? {
                    let event: Value =
                        serde_json::from_str(&line).map_err(|_| "neon-error:invalid reply")?;
                    let step = &event["step_update"];
                    if step["step_type"] == "tool" {
                        let index = step["step_index"].as_u64();
                        match step["state"].as_str() {
                            Some("ACTIVE" | "PENDING") => {
                                active.insert(index);
                            }
                            Some("ERROR") => {
                                active.remove(&index);
                            }
                            _ => return Err("neon-error:tool ran"),
                        }
                    }
                    if event["event"] == "result" {
                        answer = serde_json::from_value::<Answer>(event["result"].clone()).ok();
                    }
                }
                if !active.is_empty() {
                    return Err("neon-error:unresolved tool");
                }
                answer
                    .filter(|a| {
                        a.status == "SUCCESS"
                            && !a.response.trim().is_empty()
                            && valid_id(&a.conversation_id)
                            && resume.is_none_or(|id| id == a.conversation_id)
                    })
                    .ok_or("neon-error:invalid reply")
            };
            let (_, answer) = tokio::try_join!(send, receive)?;
            child
                .wait()
                .await
                .ok()
                .filter(|status| status.success())
                .ok_or("neon-error:agy exit")?;
            Ok(answer)
        })
        .await
        .unwrap_or(Err("neon-error:timeout"));
        if result.is_err() {
            let _ = child.kill().await;
        }
        result
    }
}
