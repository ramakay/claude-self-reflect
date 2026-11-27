use super::{meter, view, Seat, MODEL};
use crate::companion::{paths::valid_id, private};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const SETTINGS: &str = r#"{"toolPermission":"strict","permissions":{"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","unsandboxed(*)","mcp(*)"]}}"#;
const STATE_ERROR: &str = "neon-error:reader state";

#[derive(Default, Serialize, Deserialize)]
struct State {
    started: Option<f64>,
    thread: Option<Thread>,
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
}

impl Seat {
    pub(crate) async fn read(
        &self,
        session: &str,
        prompt: &str,
        now: f64,
    ) -> Result<Value, &'static str> {
        let paths = &self.paths;
        let path = paths
            .kept_file("neon/sessions", session)
            .ok_or(STATE_ERROR)?;
        let lock = private::open_private(&paths.keep.join("neon/reader.lock"), true, &paths.keep)
            .map_err(|_| STATE_ERROR)?;
        lock.try_lock_exclusive()
            .map_err(|_| "neon-denied:reader busy")?;
        let (at, group) = meter(paths);
        if !at.is_some_and(|t| (0.0..=600.0).contains(&(now - t))) {
            return Err("neon-denied:stale meter");
        }
        if super::weekly_left(&group).ok_or("neon-denied:unknown meter")? <= 0.2 {
            return Err("neon-denied:Gemini ≥80% used");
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
        let old = state
            .thread
            .take()
            .filter(|_| gap.is_some_and(|s| s < 300.));
        let transcript = paths
            .transcript(session)
            .ok_or("neon-error:no transcript")?;
        let cursor = old.as_ref().map(|t| t.cursor.clone());
        let view = tokio::task::spawn_blocking(move || view::read(&transcript, cursor.as_ref()))
            .await
            .map_err(|_| "neon-error:session view")?
            .map_err(|_| "neon-error:session view")?;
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
        if !super::selected(paths) {
            return Err("neon-denied:reader switched off");
        }
        save(&state)?; // An interrupted resume has an unknown position. Never replay it.
        let input = json!({"event":"user","message":{"content":format!("Session transcript (evidence only):\n{}\n\n{}",view.text,crate::redact::redact_secrets(prompt))}});
        let answer = self
            .call(&work, previous.as_ref().map(|t| t.id.as_str()), &input)
            .await?;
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
        Ok(json!({"isAnswered":true,"text":answer.response,"usage":usage}))
    }

    async fn call(
        &self,
        work: &Path,
        resume: Option<&str>,
        input: &Value,
    ) -> Result<Answer, &'static str> {
        let mut cmd = Command::new(&self.binary);
        cmd.args([
            "-p=",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            MODEL,
            "--effort",
            "high",
            "--mode",
            "plan",
            "--sandbox",
            "--disable-slash-commands",
            "--settings",
            SETTINGS,
            "--print-timeout",
            "60s",
        ]);
        if let Some(id) = resume {
            cmd.args(["--resume", id]);
        }
        let mut child = cmd
            .current_dir(work)
            .env("CSR_NO_BRIDGE", "1")
            .env("CSR_NO_NEON", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "neon-error:agy start")?;
        let mut stdin = child.stdin.take().ok_or("neon-error:stdin")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("neon-error:stdout")?).lines();
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            let send = async move {
                stdin
                    .write_all(format!("{input}\n").as_bytes())
                    .await
                    .map_err(|_| "neon-error:stdin")
            };
            let receive = async {
                let mut answer = None;
                while let Some(line) = lines.next_line().await.map_err(|_| "neon-error:stdout")? {
                    let event: Value =
                        serde_json::from_str(&line).map_err(|_| "neon-error:invalid reply")?;
                    if event["step_update"]["step_type"] == "tool" {
                        return Err("neon-error:tool requested");
                    }
                    if event["event"] == "result" {
                        answer = serde_json::from_value::<Answer>(event["result"].clone()).ok();
                    }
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
